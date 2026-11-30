# Ray tracing in this fork: what the title does and what has been built

Status, 2026-11-25, midday: **with `VICTORY_BVH_BUILDER=1` rooms get their
indirect light** (runs light-10, light-11, n19), for some 40 ms more of the
card's time a frame (the dorm: 75 of 90 ms busy against 34 of 64). Off by
default. **`VICTORY_AMBIENT=1`** puts an estimate of that light in its place
for next to nothing (below).

## What the title does

The title's indirect light (probes, bounce, reflections) and the
shadows of its lamps and sun are ray traced. Without them, anything the sun
does not hit directly is black: interiors, the shadowed side of a face, rooms
lit only by lamps.

The title does not use a ray-tracing API:

- Traversal is ordinary compute-shader code: a per-thread stack in shared
  memory, and loads through raw 40-bit addresses of title memory.
- The static world's acceleration structures ship pre-built in the title's
  data, in the console GPU's native node format (64-byte nodes: box nodes with
  four children and 16-bit float bounds, 128-byte box nodes with 32-bit float
  bounds, triangle nodes, instance nodes). They are unpacked on the GPU.
- A set of builder programs (from the title's `XboxBvhBuilder.dll`, 52 compute
  programs) builds and refits the dynamic structures on the GPU every frame.
- Only the per-node test is hardware: the instructions
  `image_bvh64_intersect_ray` and `image_bvh_intersect_ray`. One call tests a
  ray against a box node's four children (returning the hit children, nearest
  first) or against a triangle node (returning the intersection's numerator,
  denominator and barycentric numerators).

So mapping this onto the host's own ray tracing (DXR) is not practical: the
layer would have to know the geometry behind structures the title never
describes to it, and the traversal loops live in 64 of the title's own
programs. This fork runs the title's builder and traversal as translated
shaders and emulates the one instruction.

## What this fork adds

1. **The builder programs translate** (all 52, with host pipelines on the RX
   7900 XTX; the title creates 53 such pipelines). They pass buffer addresses in a spilled parameter table
   rather than in descriptors. Added: the spilled user-data table, root
   unordered-access views (translator and host binding), byte and 16-bit buffer
   accesses, and several control-flow shapes.
2. **Title memory by raw address from shaders.** A directory with one entry per
   64 KiB of title address space leads a shader to the layer's host copy of
   that memory; loads, stores, atomic add/sub and float min/max go through it.
   Before a dispatch the host makes ready the memory its root views and root
   constants name.
3. **The ray test, emulated in DXIL.** Four slab tests and a sorting network
   for box nodes; a watertight ray/triangle test for triangle nodes; both forms
   of the instruction. A plain Rust reference lives in
   `crates/victory-shader/src/bvh.rs`; tests run the emitted DXIL on the GPU
   over 311 ray/node cases and compare with the reference bit for bit.
4. **The trace and shading programs translate** (59 of 64 trace programs, and
   the irradiance-cache shading program). This needed lane masks treated as
   plain numbers on some paths, and exact forms for programs written for
   64-lane waves running on a GPU with 32-lane waves.
5. **A safety rule on the host side.** The builder's stages run only while
   every builder pipeline the title has created has a host pipeline; otherwise
   none run (`VICTORY_BVH_BUILDER=1` asks for it; `VICTORY_BVH_QUARANTINE=1`
   also keeps the builder's stores out of title memory, for a first test). A
   partly working builder wrote garbage bounds into title memory and crashed
   the title.

## The structures (from dumps of the arenas, `VICTORY_MEMORY_DUMP`)

- Header, 64 bytes: dword 0 the version 6 in the low half and marks in the high
  (0x8000 bottom level, 0x4 compacted, 0x2 rehydrated, 0x100 still packed),
  dword 1 the size in 64-byte nodes, 3 the number of elements, 4-9 the bounds,
  10 the offset of the box nodes, 12 the root's node pointer, 13 the offset of
  the elements, 14 the offset of the parent table (from the header; the static
  ones' index counts the leaves too, so it is negative).
- An instance is 128 bytes at the top level's offset 13: a 3x4 matrix in dwords
  0-11, id and mask, flags, the root pointer (bit 30 set for static ones), the
  bottom level's address in 256-byte units.
- The static world's structures are shipped **packed ("dehydrated")** and
  unpacked in place, once, by DecompressHeader, Box32/Box16Rehydration and
  LeafRehydration when they have been streamed in (3,000 in the opening).
- Dynamic ones are built, their compacted size read back by the title from a
  small buffer, and copied to a place of that size.

## How title memory by address is held (`memory.rs`)

Pages of 64 KiB in arenas on the card, whole title buffers in their own copies,
pages with small title buffers as windows of title memory. The module's
comment has the rules. In short: what the builder stores stays on the card
(only small title buffers it was given to write come back); a packed structure
goes up whole when the builder comes to it; title buffers take its stores only
after it was given them as an unordered access view.

| variable | does |
|---|---|
| `VICTORY_BVH_BUILDER=1` | the builder's stages run |
| `VICTORY_MEMORY_WATERFALL=1` | title memory read by address, and the node test, take one copy's view for the wave in a loop over the lanes' copies (off: a view per lane; part of the translation) |
| `VICTORY_WALK_LIMIT=<steps>` | walks through ray-tracing structures end after so many steps, 1024 measured (off: the stage's loop limit; part of the translation) |
| `VICTORY_RT_NAN_KEEP=1` | programs that trace rays leave a texel as it was instead of storing a NaN (off; part of the translation) |
| `VICTORY_BVH_FENCES=0` | no fences around the builder's buffer atomics (beloooo's 72e748ea has them too) |
| `VICTORY_BVH_SIZES_WAIT=1` | submissions that ask for structures' sizes are waited for (off: no help, slow) |
| `VICTORY_BVH_BOUNDS=0` | the builder's accesses are not bounded |
| `VICTORY_BVH_TRACE=1` | logs what sizes are asked, when they came, and the copies (diagnostics) |
| `VICTORY_BVH_QUARANTINE=1` | nothing it stores comes back to title memory |
| `VICTORY_BVH_CLONE_BOUND=1` | the builder's clone program stops after its first round when the header's node count is 2^20 or more (off; part of the translation) |
| `VICTORY_BVH_COPY_WHOLE=1` | both sides of a compaction copy of a structure over 4 MiB are readied whole, up to 64 MiB a side (off) |
| `VICTORY_FAULT_STORES=1` | a store that found no page gets its page past the cap in all (off) |
| `VICTORY_FAULT_CAPS=<a frame>,<in all>` | pages taken from the faults of one frame and in all (128,2048; `128,16384` with the structures whole). A page is 64 KiB, held as title memory and as card memory: the default cap in all is at most 128 MB of each, `16384` at most 1 GB of each. The runs measured so far stayed under 2,900 pages (about 180 MB) |
| `VICTORY_BVH_GEOMETRY=1` | before the builder unpacks a streamed structure's leaves, the index and vertex buffers its geometry records name are made ready (off). Without it most of those reads gave 0 in the builder's first frames and the structure kept leaves at zero or on one point: walls and floors rays go through |
| `VICTORY_SLOT_COPY_LATE=1` | the title's copy of a structure's compacted size into its read-back memory is made once the list has run, not at submission (off). At submission it copied the slot's previous answer: the title reserved too little and the clone ran over the structures behind its target |
| `VICTORY_BVH_BARRIER=1` | a barrier between the builder's dispatches and after the last (off) |
| `VICTORY_FAULT_BUDGET=<pages>` | faulted pages kept in two queues (2Q) of that many, the oldest given back (0: the cap in all, as before) |
| `VICTORY_FAULT_PERSIST=<frames>,<pages>` | a page that faulted in so many frames is taken past the cap, up to so many pages (off) |
| `VICTORY_FAULT_WINDOWS=1` | pages that keep faulting inside a window of title memory get the window's copy (off) |
| `VICTORY_BUILT_MB=<n>` | what is readied from a view the builder writes, a structure being built (4) |
| `VICTORY_BVH_SWEEP=<frames>` | frames over which every page is looked at once (128) |
| `VICTORY_MEMORY_CARD_MB` | the most of it on the card (4096) |
| `VICTORY_MEMORY_DUMP=<folder>` | a file `go` there writes the arenas out (diagnostics) |
| `VICTORY_UPLOAD_LOW=0`, `VICTORY_LENT_HEAP=0` | lists' upload memory above 2^40, no view heap for lists without one, as before |

Every ten seconds the log has a line "title memory by address: ..." with pages,
dispatches, faults and what came.

## Hardware ray tracing (`VICTORY_HWRT`, experimental, off by default)

The title walks its structures in compute code; the host card's own ray
tracing is not used. `VICTORY_HWRT` is the start of a port to it: PC (DXR)
copies of the title's structures, and `RayQuery` in place of a trace program's
walk. It needs `VICTORY_BVH_BUILDER=1` and a card with DXR 1.1.

| `VICTORY_HWRT` | |
|---|---|
| unset | nothing of this runs |
| `1` | part 1 (avatarmanz, `hwrt.rs`): a PC copy of every bottom-level structure the title builds, built from the inputs the title hands its builder. Counted, not traced. Geometries whose indices are the console's packed stream (format `R16_TYPELESS`, more than half of them) are left out: no PC builder takes that stream |
| `2` | (`hwcopy.rs`) PC copies made from what the title's builder wrote instead: bottom levels from the leaves of the console structure, top levels from its instance nodes. The trace program the translator has a patch for walks them with `RayQuery` |

How `2` works:

- **Bottom levels.** After each build, rehydration or update a pass copies the
  structure's 64-byte header where the CPU reads it. A frame or two later the
  header gives the number of leaves and where they lie; a pass reads the leaves
  through the directory of title memory by address and writes triangles, and
  the host's builder builds from those (a refit where the title updated).
  Triangle `k` of leaf `i` is PC primitive `2i + k`, so a PC hit names its
  console leaf.
- **Top levels.** A pass turns the console's instance nodes into PC instance
  descriptions (transform: the inverse of the node's world-to-object one; the
  bottom level's PC copy looked up by its console address). PC instance `j` is
  console instance node `j`.
- **The translator** (`ir.rs` `hwrt_patch`, `emit/intersect.rs`
  `bvh_rayquery`): a known trace program's walk loop is replaced by one
  `RayQuery` against the PC top level (root SRV slots 248-251, picked by the
  console address the program holds), and the committed hit is put back as the
  console values the rest of the program reads (instance node pointer, leaf
  pointer, distance, barycentrics). A top level with no PC copy falls back to
  the program's own walk. Translations with the patch are cached apart.

State, 2026-11-29 (RX 9070 XT, Linux, vkd3d-proton):

- Some 98% of instances get a PC copy, for about 1.6 GB of the card's memory;
  no lost device in the runs made.
- **One program is patched (`32ed072b`), and it traced no rays in the world**
  (the counter on root UAV 252, logged with the copies' state). So `2` changes
  neither the picture nor the speed yet; it costs the copies.
- Not done: the other trace programs (`e8c96235` costs the most card time),
  non-opaque leaves (some 7%; they need the title's own test per candidate),
  the packed index stream for `1`.
- Measured with a per-pipeline timing of the card (on the tree this was made on): the six trace programs that run take
  about 4 ms of a 90 ms frame on this PC, so the gain to be had is small next
  to what the CPU spends preparing a frame.

Diagnostics, all off: `VICTORY_BVH_LOG=1` (the title's builder calls, by kind,
every 10 s, passed through unchanged), `VICTORY_HWRT_CHECK=1|2` (inputs of
part 1 checked and logged), `VICTORY_HWRT_DRY=1` (part 1 without the build
call), `VICTORY_HWRT_KEEP=<frames>` (how long a replaced PC structure is kept,
8), `VICTORY_HWRT_TYPELESS_AS_UINT` (part 1: pass packed index streams as
indices; faults RADV).

## Broken structures: the three switches above together

Run on 2026-11-29 (RX 9070 XT, Linux, 1080p, hands-off, the arenas dumped
110 s in with `VICTORY_MEMORY_DUMP` and walked offline as a ray would), both
with `VICTORY_FAULT_CAPS=128,16384`:

| | unset | `VICTORY_BVH_GEOMETRY=1 VICTORY_SLOT_COPY_LATE=1 VICTORY_BVH_BARRIER=1` |
|---|---|---|
| bottom levels the instances name that are no structure at all (a garbage header) | 107 of 1,260 | 0 of 1,429 |
| pointers past their structure's end | 5,635 | 6 |
| child pointers of a kind that does not exist (`0xb...`) | 4,813 | 0 |
| triangle nodes that are zeros | 824 | 0 |
| box nodes that are zeros / without children | 198 / 225 | 71 / 92 |
| child pointer 0 | 919 | 360 |
| frame rate at the end | 6-9 fps | 16-17 fps |

What it looks like without them: light through walls and floors, the sky
reflected indoors, rooms speckled and darkened, huge triangles following the
player. Not yet on by default: tested on one card, on Linux only.

## Known gaps

- Dynamic structures overlap each other (8 of 65 good in run light-10, 48 of
  275 in light-15). Part of the cause, run light-11's trace (`VICTORY_BVH_TRACE=1`): the title asks for a new
  structure's compacted size, reads it one or two frames later without looking
  whether it is there, takes memory of that size and has the structure copied
  into it. Our submissions land up to two frames late; the title read what the
  slot held before, another structure's size, and the copy wrote over the
  neighbours. Waiting for a submission that asks (`VICTORY_BVH_SIZES_WAIT=1`)
  did not mend it and costs some 20 ms a frame (light-15): the title asks in
  every frame, and what it read was as old as before. Open.
- What a structure that was written over says of its size sent the builder's
  copy of it through gigabytes of other structures; bounded now
  (`VICTORY_BVH_BOUNDS`). Pages touched that are not there: 2,500 a frame
  before, 90 after (the dorm).
- The card's time in the dorm with the builder (timing run light-13, title's
  commands 84 ms): `CopyForBVHUpdate` 13.3 ms in 63 dispatches (before the
  bound), traces 24 ms (`RaytraceVBuffer` 7.9, screen probes 6.4, irradiance
  cache 3.5, primary probes 2.3, shadows 1.6).
- Captures made on 2026-11-25 (builder on or off) hang the card in a replay
  (cause unknown; do not try).
- Five shadow-mask trace programs do not translate (a structure's address out
  of a descriptor picked from the heap by a computed index: the host would have
  to give a table of addresses by slot). The title did not create them in any
  run so far.
- An access to a page that is not there is lost (a read gives zero, a store is
  dropped).
- Not publicly documented, and assumed: the instruction's rounding, the order
  of two boxes entered at the same distance, and the result for a ray exactly
  through an edge.

## Without rays: the stand-in (`crates/victory-gpu/src/ambient.rs`)

Without structures every ray misses. The title's program that resolves the
diffuse light of its screen probes (`CS_ScreenProbes_TemporalResolve_*`, list
184 of a frame) then leaves the sky's light outdoors, nothing indoors, and in
blocks of tiles what the probes' memory held. `VICTORY_AMBIENT=<share>` raises
it to an estimate right after that program: the title keeps, for its own screen
traces, the light visible surfaces send out (`CS_CacheScreenSpaceRadiance`,
1280x720, the frame before); its mean in 64x36 cells is gathered at 160x90
points, each cell weighted by the share of the surroundings it covers, as a
directional value; each pixel takes it between the points by depth, with its
normal and a shade in creases. So level and tint follow the hour, the room and
its lamps. What the program left counts up to four times the estimate.

Where it can be put, and the crease shade, are beloooo's (VIctory-Belobug-AMD
06031237, 4f45ab88, cd9f78ce); `VICTORY_AMBIENT=constant:<level>` is that
fork's constant.

| variable | does |
|---|---|
| `VICTORY_AMBIENT=<share>` | the estimate, 1 all of it (unset: the title's own) |
| `VICTORY_AMBIENT=constant:<level>` | the same light everywhere |
| `VICTORY_AMBIENT_SHADE=<strength>,<metres>` | the creases (1,0.6) |
| `VICTORY_AMBIENT_AIR=<multiple>` | what the air scatters is bounded by a multiple of the light around (off: the brown veil in the day room stays with it, light-14) |

It is off while the builder runs.

## Where to look

- `crates/victory-shader/src/bvh.rs`: the reference for the node test.
- `crates/victory-shader/src/emit/lower.rs`: the lowering of the two
  instructions and of memory by address (`Lower::memory`).
- `crates/victory-shader/src/resource.rs`: address tracking for descriptors
  and raw addresses.
- `crates/victory-gpu/src/pipeline.rs`, `draw.rs`: the builder rule and the
  host side of root views and title memory.
