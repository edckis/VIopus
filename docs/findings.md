# What was learned on the RX 7900 XTX (2026-11-23 to 2026-11-25)

One PC: i9-12900K (8 fast cores, 8 slow ones, 24 threads), 64 GB, Radeon RX 7900 XTX
24 GB, Windows 11, 1440p, Series X profile. Figures are of diagnostics builds with a
screenshot a second. Scenes are not the same from run to run, so read differences
under about 5 % as nothing. What a switch does is in the comment where it is read.

## Where a frame goes

Median of whole runs, same part of the prologue: 280 ms, then 124, 103, 75, now 46-65.
On the water (first boat mission) 46-53 ms.

The title needs 33 ms. Of a 55 ms frame on the water:

- **The thread that prepares submissions: 48 ms.** It is the wall. Steps of the lists
  18 (refreshes of host copies 10), steps done on the card 7, waiting for descriptor
  records 6, asking the write watch 5, copies in the card's memory 4, the title's bytes
  under shader writes 4.
- **The card: about 41 ms busy**, the next wall.
- **List calls: 36,000 a frame, 230 ms of work** spread over eight threads. In a street
  chase 67,000 calls and 430 ms.
- Descriptor records copied as plain bytes: 400,000 slots looked at, 40,000 mirrored a
  frame, most of them empty.
- Landing what shaders wrote: 16 MB a frame put as dwords, on a thread of its own.

## The one idea behind most of it

On the console the CPU and the graphics processor share memory. Here they do not, so
everything one writes and the other reads must be noticed and moved. Every large cost
is one of four: **noticing** writes of the title (write watch, guards), **noticing**
writes of shaders (hashes on the card, compares on the CPU), **moving** them, and
**waiting** until an order is safe. Gains came from making each of them narrower
(dwords, not pages), wider (threads, AVX2) or later (on the card, behind the frame),
in that order of size:

| What | Frame before | after |
|---|---|---|
| Descriptor records of draws' tables left to the draws | 280 ms | about 124 |
| Our hash passes over card copies, 64 threads a piece | card 79 ms | 66 |
| Preparing on a thread of its own, refreshes and records spread | 103 | 75 |
| List calls written down and translated by eight threads (`VICTORY_THIN`) | 75 | 68 |
| Submissions joined, card steps, textures sent ahead | 68 | about 63 |
| Title bytes under shader writes compared with AVX2 on six threads | 14 ms of it | 4-7 |
| Stores into guarded memory looked at first, fewer guards reset | 69 ms of threads' time | about 6 |

(Each figure is from the run in which it was measured; they overlap and do not add up.)

## Faults found, and what they were

- **Boats sank, the sea plane went under.** The ocean's height and displacement maps are
  textures that compute passes write and the title's physics sample on the CPU. They were
  never brought back to title memory. Fixed by Geckomacabre's read-back as merged in
  fxceless/victory-fork f5c03f3b; on by default here (`VICTORY_TEXTURE_BACK=0`: off).
  With it the boat stays up through a whole run; without it sank in every one.
- **A device loss about every 16 minutes**: a page fault inside a texture made in the same
  tenth of a second. A slot showed it before its upload had run.
  `VICTORY_SHOW_AFTER=1`; none in the sessions since (likely fixed, not proven).
- **A rare lost write** (6 of 200 runs of a stress test): a view was mapped between our
  look at its guards and our lock, and views were opened one after another. None in 603
  runs after.
- **Blocky patches**: indirect dispatches cut at 65,535 groups.
- **Square holes and dashed edges in shadows**: pixel shaders that read their quad's
  neighbours with wave reads; on AMD helper lanes take no part in them.
- **Cube reflections too blurred, wrong materials**: DXIL's `Log` is base 2, and
  normalized buffer codes were one step off.
- **Every ray missed**: the dispatch flag that says counts are threads, not groups.

- **Ray-tracing structures broken at the source, twice.** The builder's leaf
  unpacking read index and vertex buffers that had no host copy (zeros), and
  the title's copy of a structure's compacted size ran at submission, before
  the dispatch that answers it, so clones overran their targets. Both are
  mended behind `VICTORY_BVH_GEOMETRY=1` and `VICTORY_SLOT_COPY_LATE=1` (with
  `VICTORY_BVH_BARRIER=1`); numbers in `docs/fork-ray-tracing.md`. Light
  through walls with ray tracing on is this.

## Measured and not worth it

- Unordered early pipelines for everything (AMD's compiler crashed).
- Series S profile, smaller textures, a second drawing queue, `ASYNC_SUBMIT` off.
- Mapping pages on sixteen threads: no more pages mapped, frames longer.
- Scalar buffer loads four dwords a call (`VICTORY_SHADER_OPT=127`): no gain on this card.
- Wave sizes, fused multiply-adds, fast reciprocals, raw picked buffers, leaving out
  barriers: nothing to 0.1 ms each. Exact RDNA float rules (`VICTORY_RDNA_FLOAT`): 0.8 ms.
- Running the console's shader code natively on the card: the Windows driver takes no raw
  code, the two generations differ, and a Vulkan host layer ends at the same compiler. What
  is left to gain from shader code was guessed at under 1 ms.
- An on-screen panel of numbers (`VICTORY_PANEL`): it helps finding where a frame goes but
  costs some, so it is off and F3 shows it.

## What is next

1. The preparing thread: split what one submission does over two threads in a row; ask
   for the next submission while this one is sent; view the card's own buffers where fills
   copy them now.
2. The card: small buffers' copies in its own memory (`VICTORY_CARD_BUFFERS_MIN_KB=64`,
   after fxceless c36971b2, wins over `VICTORY_CARD_BUFFERS_MIN_MB`; not measured here
   yet), and the passes that run for nothing
   without rays.
3. Stalls: 270-660 s of a session were full of frames over 200 ms, almost all while new
   pipelines were made. `victory warm`, and a quarter of the workers for the slow ones.
4. Outdoor flicker: suspected to be one bad indirect record that uses up its list's
   budget, so that every later draw of it is empty. The log's frame line counts them;
   `VICTORY_INDIRECT_REST=0` is the experiment.
5. Memory, 40-46 GB private: lists' allocators 9 GB, windows 7, uploads 4
   (`VICTORY_MEMORY_MAP=1` lists it).

## The other repositories, compared

Read up to 2026-11-25: Marvisak/VIctory, fxceless/victory-fork, DexNom/VIctory,
Belobug/VIctory-Belobug-AMD, FQY55kai/ZJOU-VICTORY. What was taken is in the history,
each commit naming its source. In short:

- Marvisak's commits hardly apply any more; nearly all of what they fix is here, often
  another way. Taken: nearest normalized codes, d16 views, shader model flags.
- fxceless: the base. Newest taken: texture read-back, small buffers on the card, hashes
  over a buffer's own bytes.
- DexNom: thread counts of ray dispatches, cube gradients, joined sparse ranges.
- Belobug: pipeline workers for screen passes, the ambient stand-in's idea, pipeline and
  constant buffer bookkeeping (romainhedouin).
- ZJOU: render targets not set again; some shader corrections are being looked at.

## Placed-copy refusals on the Boat Scene (issue #37, 2026-11-28)

`VICTORY_PLACED_BLOCKERS=1` counts the first dependency in each actual
placed-copy planner refusal. It distinguishes a single list occurrence, a
different list, and a repeated submission of the same list. Fill classes
record whether the chosen copy covers the entire requested range.

On an RX 7900 XTX (driver 32.0.32029.2010), Core Ultra 9 285K and 64 GiB RAM,
two 270-second runs used diagnostic build `5a11fd9` over AMD main `fdafaef`.
They started from the same Boat Scene save and used Series X, FSR Quality
2560×1440 to 3840×2160, native D3D12 and ray tracing. Placed ordering and exact
refusal diagnostics were enabled throughout. The launcher targeted one
screenshot per second and used the same scripted input for both runs.

All 1,155 control refusals and all 1,139 coalescing-arm refusals were fully
contained fills later in the same list occurrence. These are counts grouped
by when the frame-rate logger reported them. The classification does not
identify the producer's source or prove the fill can be forwarded safely.

The adjacent-transfer coalescing experiment kept the original order and
staging layout. It saved zero D3D12 copy calls across 374 reports through the
full enabled launch, including 252 reports in the measurement window. The
walking medians were 117.32 and 99.11 ms, with p90s of 224.62 and 225.40 ms.
Standing medians were 97.74 and 100.62 ms, with p90s of 197.40 and 213.33 ms.
The walking views diverged, and the counters give no evidence that fewer
copy commands explain the timing difference. The coalescer remains a local
experiment.

Peak private RAM and dedicated VRAM were 40.42/17.07 GiB and 40.22/17.12 GiB.
Both runs reached their planned stops with no logged runtime failures. The
matched wide porch shots at +235 and +250 seconds showed the same brown rail
slats and stairs. The enabled capture shows brief darkening on the ladder
and nearby rail around +124 to +134 seconds. Character poses differ at that
point, and there was one run per setting. The regular capture covered 251 and
261 of the 270 measured seconds, respectively. Record whether each same-list
producer uses a prepared upload or a GPU-written host copy before widening
any forwarding rule.

The follow-up source census found 1,113 fully covered same-list blockers. All
were GPU-written host copies feeding dynamic constant slots. A local producer
snapshot experiment eliminated the measured blockers, with mixed walking
times across runs. In a three-arm comparison, the full and resource-local
middle barriers both eliminated 1,120 measured blockers and 298 placed-copy
wait summaries. Walking median/p90 was 81.23/215.29 ms with the full barrier
and 82.18/217.84 ms with the local barrier. Capture destinations differed
between those two arms. See issue #37 comments 342, 358 and 363.

A diagnostic-only follow-up counted 59,492 retained distinct-resource stages.
Only 13,236 stages received a successfully materialized snapshot before their
backing list closed. First use followed zero recorded deferred steps in 2,206
cases and at least five in 11,030 cases. It found no consecutive Thin
`COPY_MEMORY` and `DISPATCH` or `DISPATCH_X` packets in the same chunk. The
deferred-step distance does not establish native command adjacency. The
census points to unused staging as a profiling target. See issue #37 comment
364.

A local D3D12 predication experiment kept the original destination copy
unconditional and selected whether to populate the private stage at list
close. GPU readback verified the used and skipped writes and replay. Two
Boat comparisons with reversed run order marked about 78% of private writes
to skip. The first pair was faster with predication against an unusually
slow full-barrier pass. In the reversed pair walking medians were within
0.20 ms. Predication increased walking p90 from 231.83 to 243.49 ms and p99
from 398.22 to 465.27 ms. The observed reduction in staging writes did not
produce a repeatable speed benefit. The patch remains local. See issue #37
comments 366 and 367 for both test orders.
