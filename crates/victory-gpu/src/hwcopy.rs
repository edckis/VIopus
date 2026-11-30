//! The hardware ray-tracing port, PC copies made from the console's own
//! structures (`VICTORY_HWRT=2`, off by default).
//!
//! Where [`crate::hwrt`] builds a PC structure from the inputs the title
//! hands its builder (vertex and index buffers, which often have no host
//! copy yet, and the offline structures' packed index streams, which no PC
//! builder takes), this builds it from what the title's builder made:
//!
//! - **Bottom levels.** After each bottom-level build, rehydration or
//!   update the title records, a pass of ours copies the structure's 64-byte
//!   header to memory the CPU reads. Once it is there (a frame or two later)
//!   the header says how many leaves the structure has and where they lie,
//!   and the next list the title gives the builder records a pass that reads
//!   every leaf through the title-memory directory ([`crate::memory`]) and
//!   writes its triangles out, and the PC builder builds from those.
//! - **Top levels.** After each top-level build, a pass turns the
//!   console's instance nodes into PC instance descriptions (the transform
//!   the inverse of the node's world-to-object one, so the PC object space
//!   is the one the leaves are stored in; the bottom level's PC copy looked
//!   up by its console address), and the PC builder builds the top level.
//!
//! The console structure layout (`docs/fork-ray-tracing.md`): a
//! bottom level's leaves are an array of 64-byte nodes, `numElements` of
//! them at `offsetToElements`; each holds up to two triangles (the second
//! where its quad flag is set), its geometry index and flags, and their
//! primitive indices. Every leaf a ray can reach is in the array and every
//! leaf of the array can be reached (checked on two dumps). Triangle `k` of
//! leaf `i` is PC primitive `2i + k`, in one of two PC geometries, opaque
//! and not: the slot of the other geometry holds an inactive triangle (a
//! NaN corner). So the console leaf a PC hit stands for is known from the
//! primitive index alone: node pointer `((offsetToElements + 64 i) >> 6)
//! << 3 | k`. A top level's PC instance `j` is console instance node `j`:
//! its `InstanceContributionToHitGroupIndex` holds `j`, its `InstanceID`
//! the bottom level's row in the table the pass looked it up in.
//!
//! What traces through these structures: the trace programs the translator
//! has a patch for (`victory_shader::ir::hwrt_patch`), with `RayQuery`; the
//! others keep their own walk of the console structures.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, s};

/// Whether PC copies are made from the console's structures
/// (`VICTORY_HWRT=2`; `1` is [`crate::hwrt`]'s copies from the inputs).
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT").is_some_and(|v| v == "2"))
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), SRV(t0), UAV(u0), UAV(u1), DescriptorTable(UAV(u0, space=1, numDescriptors=4096))"
cbuffer C : register(b0) { uint4 c0; uint4 c1; };
// The title-memory directory: per 64 KiB page, the copy holding it and the
// page's byte in that copy.
ByteAddressBuffer dir : register(t0);
RWByteAddressBuffer out0 : register(u0);
RWByteAddressBuffer out1 : register(u1);
// The copies' views, from the null view on.
RWByteAddressBuffer copies[4096] : register(u0, space1);

uint2 add(uint2 a, uint b) { uint lo = a.x + b; return uint2(lo, a.y + (lo < a.x ? 1u : 0u)); }

// A dword of title memory; 0 where its page has no copy.
uint ld(uint2 a) {
    uint page = (a.y << 16) | (a.x >> 16);
    if (page >= (1u << 21)) return 0;
    uint2 e = dir.Load2(page * 8);
    uint n = e.x & 0xfffu;
    if (n == 0) return 0;
    return copies[NonUniformResourceIndex(n)].Load(e.y + (a.x & 0xfffcu));
}

// c0.xy: the structure's address; c0.z: the byte in out0; c0.w: a number
// that says the header got there.
[RootSignature(RS)]
[numthreads(16, 1, 1)]
void header(uint i : SV_GroupThreadID) {
    out0.Store(c0.z + i * 4, ld(add(c0.xy, i * 4)));
    if (i == 0) out0.Store(c0.z + 64, c0.w);
}

// Triangle k's corners among a node's five, before its own order.
static const uint TRI[12] = { 0, 1, 2, 1, 3, 2, 2, 3, 4, 2, 4, 0 };

// c0.xy: the bottom level; c0.z: its leaves; c0.w: offsetToElements.
// c1.x: the bytes of one geometry. out0: two geometries of 2 triangles a
// leaf, 36 bytes a triangle; out1: counts (leaves without a copy, opaque,
// not opaque triangles).
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void leaves(uint i : SV_DispatchThreadID) {
    if (i >= c0.z) return;
    uint2 leaf = add(c0.xy, c0.w + i * 64);
    uint w[16];
    [unroll] for (uint j = 0; j < 16; j++) w[j] = ld(add(leaf, j * 4));
    uint flags = w[12] & 0xffu;
    bool valid = w[13] != 0xffffffffu && (w[12] | w[13] | w[14] | w[15]) != 0;
    bool quad = (flags & 0x80u) != 0;
    bool opaque = (flags & 1u) != 0;
    if (!valid) out1.InterlockedAdd(0, 1);
    float nan = asfloat(0x7fc00000u);
    [unroll] for (uint k = 0; k < 2; k++) {
        uint remap = w[15] >> (8 * k);
        uint v1 = remap & 3u, v2 = (remap >> 2) & 3u;
        bool on = valid && (k == 0 || quad) && v1 < 3 && v2 < 3 && v1 != v2;
        uint v0 = on ? 3 - v1 - v2 : 0;
        uint i0 = TRI[k * 3 + v0], i1 = TRI[k * 3 + v1], i2 = TRI[k * 3 + v2];
        float3 p0 = asfloat(uint3(w[i0 * 3], w[i0 * 3 + 1], w[i0 * 3 + 2]));
        float3 p1 = asfloat(uint3(w[i1 * 3], w[i1 * 3 + 1], w[i1 * 3 + 2]));
        float3 p2 = asfloat(uint3(w[i2 * 3], w[i2 * 3 + 1], w[i2 * 3 + 2]));
        float3 off = float3(nan, nan, nan);
        uint at = (2 * i + k) * 36;
        float3 a0 = on && opaque ? p0 : off, a1 = on && opaque ? p1 : off, a2 = on && opaque ? p2 : off;
        float3 b0 = on && !opaque ? p0 : off, b1 = on && !opaque ? p1 : off, b2 = on && !opaque ? p2 : off;
        out0.Store3(at, asuint(a0)); out0.Store3(at + 12, asuint(a1)); out0.Store3(at + 24, asuint(a2));
        uint bt = c1.x + at;
        out0.Store3(bt, asuint(b0)); out0.Store3(bt + 12, asuint(b1)); out0.Store3(bt + 24, asuint(b2));
        if (on) out1.InterlockedAdd(opaque ? 4 : 8, 1);
    }
}

// c0.xy: the top level; c0.z: its instances as the title gave them; c0.w:
// rows of the table (out1: 32 bytes a row, console address, PC address,
// sorted). out0: PC instance descriptions, 64 bytes each. c1.x: the byte of
// the counts in out1 (instances with a PC copy, without).
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void instances(uint j : SV_DispatchThreadID) {
    if (j >= c0.z) return;
    uint2 tlas = c0.xy;
    uint elements = ld(add(tlas, 12));
    uint toElements = ld(add(tlas, 52));
    float4 r0 = 0, r1 = 0, r2 = 0;
    uint idMask = 0, contribFlags = j;
    uint2 pc = 0;
    if (j < elements) {
        uint2 node = add(tlas, toElements + j * 128);
        uint w[32];
        [unroll] for (uint k = 0; k < 32; k++) w[k] = ld(add(node, k * 4));
        bool live = (w[14] & 0x3fffffffu) != 0x3fffffffu && w[15] != 0;
        uint2 blas = uint2(w[15] << 8, w[15] >> 24);
        // The row of this bottom level.
        uint lo = 0, hi = c0.w, row = 0xffffffffu;
        [loop] while (live && lo < hi) {
            uint mid = (lo + hi) / 2;
            uint2 a = out1.Load2(mid * 32);
            if (a.y == blas.y && a.x == blas.x) { row = mid; break; }
            if (a.y < blas.y || (a.y == blas.y && a.x < blas.x)) lo = mid + 1; else hi = mid;
        }
        // World to object, as the node stores it (translation first).
        float3 m0 = asfloat(uint3(w[19], w[20], w[21])), m1 = asfloat(uint3(w[22], w[23], w[24])), m2 = asfloat(uint3(w[25], w[26], w[27]));
        float3 t = asfloat(uint3(w[16], w[17], w[18]));
        float3 c0r = cross(m1, m2), c1r = cross(m2, m0), c2r = cross(m0, m1);
        float det = dot(m0, c0r);
        if (row != 0xffffffffu && abs(det) > 1e-30) {
            // The inverse of [A | t]: [A^-1 | -A^-1 t]; A^-1 = cofactors^T / det.
            float3 i0 = float3(c0r.x, c1r.x, c2r.x) / det;
            float3 i1 = float3(c0r.y, c1r.y, c2r.y) / det;
            float3 i2 = float3(c0r.z, c1r.z, c2r.z) / det;
            r0 = float4(i0, -dot(i0, t));
            r1 = float4(i1, -dot(i1, t));
            r2 = float4(i2, -dot(i2, t));
            idMask = (row & 0xffffffu) | (w[12] & 0xff000000u);
            contribFlags = (j & 0xffffffu) | (((w[13] >> 24) & 0xfu) << 24);
            pc = out1.Load2(row * 32 + 8);
            out1.InterlockedAdd(c1.x, 1);
        } else if (live) {
            out1.InterlockedAdd(c1.x + 4, 1);
            // The first 64 of them, for the log.
            uint n;
            out1.InterlockedAdd(c1.x + 8, 1, n);
            if (n < 64) out1.Store2(c1.x + 16 + n * 8, blas);
        }
    }
    uint at = j * 64;
    out0.Store4(at, asuint(r0));
    out0.Store4(at + 16, asuint(r1));
    out0.Store4(at + 32, asuint(r2));
    out0.Store4(at + 48, uint4(idMask, contribFlags, pc.x, pc.y));
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    header: ID3D12PipelineState,
    leaves: ID3D12PipelineState,
    instances: ID3D12PipelineState,
}

fn make_pass(device: &ID3D12Device) -> windows::core::Result<Pass> {
    // The root signature is inside the shaders (`RS`), the same in each.
    let mut root: Option<ID3D12RootSignature> = None;
    let mut pipeline = |entry| -> windows::core::Result<ID3D12PipelineState> {
        let code = crate::host::compile(SOURCE, entry, s!("cs_5_1"))?;
        if root.is_none() {
            // SAFETY: a plain creation from the compiled shader.
            root = Some(unsafe { device.CreateRootSignature(0, &code) }?);
        }
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            // SAFETY: borrowed for the call; the root signature outlives it.
            pRootSignature: unsafe { std::mem::transmute_copy(&root) },
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: code.as_ptr().cast(),
                BytecodeLength: code.len(),
            },
            ..Default::default()
        };
        // SAFETY: a plain creation.
        unsafe { device.CreateComputePipelineState(&desc) }
    };
    let (header, leaves, instances) = (
        pipeline(s!("header"))?,
        pipeline(s!("leaves"))?,
        pipeline(s!("instances"))?,
    );
    Ok(Pass {
        header,
        leaves,
        instances,
        root: root.ok_or_else(windows::core::Error::empty)?,
    })
}

/// Header slots in the ring the CPU reads (80 bytes each: 64 of header, the
/// number that says it got there, room).
const HEADER_SLOTS: u32 = 4096;
const HEADER_SLOT: u32 = 80;
/// Rows of the table of bottom levels, and the versions of it kept (one per
/// frame the card may be behind by).
const TABLE_ROWS: u32 = 1 << 16;
const TABLE_VERSIONS: u32 = 8;
/// Bytes of the ring the leaves' triangles go to before a build.
const INPUT: u64 = 256 << 20;
/// Bytes of the ring builds' scratch memory comes from.
const SCRATCH: u64 = 512 << 20;
/// Bytes of PC bottom levels in all, at most.
const BUDGET: u64 = 3 << 30;
/// Leaves of one bottom level, at most (the input ring's third).
const MOST_LEAVES: u32 = (INPUT / 3 / 144) as u32;

struct Blas {
    #[allow(dead_code)]
    buffer: ID3D12Resource,
    gpu: u64,
    bytes: u64,
    to_elements: u32,
    leaves: u32,
    /// Built so it may be updated.
    updatable: bool,
}

struct Tlas {
    descs: ID3D12Resource,
    descs_gpu: u64,
    capacity: u32,
    /// Held: the structure's memory.
    #[allow(dead_code)]
    structure: ID3D12Resource,
    structure_bytes: u64,
    gpu: u64,
}

struct Ring {
    buffer: ID3D12Resource,
    gpu: u64,
    size: u64,
    next: u64,
}

impl Ring {
    fn take(&mut self, bytes: u64) -> Option<u64> {
        let bytes = bytes.next_multiple_of(256);
        if bytes > self.size {
            return None;
        }
        if self.next + bytes > self.size {
            self.next = 0;
        }
        let at = self.next;
        self.next += bytes;
        Some(self.gpu + at)
    }
}

struct State {
    pass: Pass,
    headers: (ID3D12Resource, *mut u8),
    next_slot: u32,
    seq: u32,
    /// Header fetches on their way: slot, number, structure, frame, the
    /// build's flags.
    pending: Vec<(u32, u32, u64, u64, u32)>,
    /// Headers come back, waiting for a list to build in: structure, words,
    /// the build's flags.
    ready: Vec<(u64, [u32; 16], u32)>,
    blas: BTreeMap<u64, Arc<Blas>>,
    retired: Vec<(u64, Arc<Blas>)>,
    live_bytes: u64,
    table: (ID3D12Resource, *mut u8),
    table_version: u32,
    table_dirty: bool,
    counts: (ID3D12Resource, *mut u8),
    input: Ring,
    scratch: Ring,
    tlas: HashMap<u64, Tlas>,
    /// The input ring's bytes this frame, and the frame.
    input_frame: (u64, u64),
}

// SAFETY: D3D12 objects are free-threaded; the mapped pointers are of
// buffers this state owns, used under its mutex.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Counts since the last line.
static COUNTS: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];
const FETCHED: usize = 0;
const BUILT: usize = 1;
const LEAVES: usize = 2;
const NOT_A_STRUCTURE: usize = 3;
const DEFERRED: usize = 4;
const TOPS: usize = 5;
const INSTANCES: usize = 6;
const REFUSED: usize = 7;
const ALIASED: usize = 8;
const NO_MEMORY: usize = 9;
const FRESH: usize = 10;
const UPDATES: usize = 11;
const REFITTED: usize = 12;
/// Rays traced with `RayQuery`, and left to the program's own walk, since the last line.
static RAYS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Updates rebuilt in full, by why: no PC copy yet, ours not updatable,
/// other leaf count, other leaf offset.
static NOT_REFITTED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn new_state(device: &ID3D12Device) -> Option<State> {
    let host = crate::host::host()?;
    let pass = make_pass(device)
        .inspect_err(
            |e| tracing::warn!(error = %e, "hardware ray tracing (VICTORY_HWRT=2): no passes"),
        )
        .ok()?;
    let headers = host.shared_buffer(u64::from(HEADER_SLOTS * HEADER_SLOT))?;
    let table = host.shared_buffer(
        u64::from(TABLE_ROWS) * 32 * u64::from(TABLE_VERSIONS) + 256 * u64::from(TABLE_VERSIONS),
    )?;
    let counts = host.shared_buffer(4096)?;
    // SAFETY: fresh mappings of these sizes.
    unsafe {
        std::ptr::write_bytes(headers.1, 0, (HEADER_SLOTS * HEADER_SLOT) as usize);
        std::ptr::write_bytes(counts.1, 0, 4096);
    }
    let ring = |size: u64, what: &str| -> Option<Ring> {
        let buffer = committed(device, size, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
        crate::host::name(&buffer, || {
            format!("hardware ray tracing (VICTORY_HWRT=2): {what}")
        });
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        Some(Ring {
            buffer,
            gpu,
            size,
            next: 0,
        })
    };
    let input = ring(INPUT, "leaf triangles")?;
    let scratch = ring(SCRATCH, "build scratch")?;
    tracing::info!(
        "hardware ray tracing (VICTORY_HWRT=2): PC copies are made from the console's structures"
    );
    Some(State {
        pass,
        headers,
        next_slot: 0,
        seq: 0,
        pending: Vec::new(),
        ready: Vec::new(),
        blas: BTreeMap::new(),
        retired: Vec::new(),
        live_bytes: 0,
        table,
        table_version: 0,
        table_dirty: true,
        counts,
        input,
        scratch,
        tlas: HashMap::new(),
        input_frame: (0, 0),
    })
}

fn committed(
    device: &ID3D12Device,
    bytes: u64,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: valid descriptions and an out pointer.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
    }
    .ok()?;
    out
}

fn uav_barrier(list: &ID3D12GraphicsCommandList4) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        ..Default::default()
    };
    // SAFETY: an open list; a barrier that names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

fn transition(
    list: &ID3D12GraphicsCommandList4,
    resource: &ID3D12Resource,
    from: D3D12_RESOURCE_STATES,
    to: D3D12_RESOURCE_STATES,
) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: borrowed for the call.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    // SAFETY: an open list; the resource is in `from` here.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// A build the title recorded, from its 48-byte description: the structure,
/// whether it is a top level, how many instances it has, and its flags
/// (allow update 1, perform update 0x20).
///
/// # Safety
/// `desc` points at a description the title passes.
unsafe fn read_desc(desc: *const u8) -> (u64, bool, u32, u32) {
    // SAFETY: the PC API's layout.
    unsafe {
        (
            desc.cast::<u64>().read_unaligned(),
            desc.add(8).cast::<u32>().read_unaligned() == 0,
            desc.add(16).cast::<u32>().read_unaligned(),
            desc.add(12).cast::<u32>().read_unaligned(),
        )
    }
}

/// After the title recorded `count` builds into `list`, their descriptions
/// `stride` bytes apart (80 for a batch, 48 for a rehydration).
///
/// # Safety
/// `list` is one of our lists and `descs` the title's descriptions.
pub unsafe fn after_builds(
    list: *const std::ffi::c_void,
    count: u32,
    descs: *const u8,
    stride: usize,
) {
    if !on() || descs.is_null() || count == 0 {
        return;
    }
    let mut bottoms = Vec::new();
    let mut tops = Vec::new();
    for i in 0..count as usize {
        // SAFETY: as the caller says.
        let (dest, top, n, flags) = unsafe { read_desc(descs.add(stride * i)) };
        if dest == 0 {
            continue;
        }
        if top {
            tops.push((dest, n));
        } else {
            COUNTS[if flags & 0x20 != 0 { UPDATES } else { FRESH }].fetch_add(1, Relaxed);
            bottoms.push((dest, flags));
        }
    }
    let ran =
        crate::external::on_host_list(list.cast(), |back| record(back.cast(), &bottoms, &tops));
    if ran.is_none() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!("hardware ray tracing (VICTORY_HWRT=2): a build's list has no host list")
        });
    }
}

/// After the title recorded a copy (clone or compaction) of structure
/// `source` to `dest` into `list`: `dest` is a structure of its own, whose
/// header is fetched as a build's is (the copy is usually recorded right
/// after the source's build, before the source's header is back, so there
/// is no PC copy of the source to name yet). Where there is one, it stands
/// for `dest` meanwhile: the bytes past the header keep their places.
///
/// # Safety
/// `list` is one of our lists.
pub unsafe fn after_copy(list: *const std::ffi::c_void, dest: u64, source: u64) {
    if !on() || dest == 0 {
        return;
    }
    {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_mut()
            && let Some(b) = state.blas.get(&source).cloned()
        {
            state.blas.insert(dest, b);
            state.table_dirty = true;
            COUNTS[ALIASED].fetch_add(1, Relaxed);
        }
    }
    // (A copy's flags: those of a plain build, so its PC copy is rebuilt, not refitted.)
    let bottoms = [(dest, 0u32)];
    let _ = crate::external::on_host_list(list.cast(), |back| record(back.cast(), &bottoms, &[]));
}

/// Records into `list` (ours, at the title's current position): the header
/// fetches of `bottoms`, the PC copies of bottom levels whose headers came
/// back, and the PC top levels of `tops`.
fn record(list: *const std::ffi::c_void, bottoms: &[(u64, u32)], tops: &[(u64, u32)]) {
    let Some(hl) = crate::list::host_list(list.cast()) else {
        return;
    };
    let Some(host) = crate::host::host() else {
        return;
    };
    let Ok(device) = host.device.cast::<ID3D12Device5>() else {
        return;
    };
    let Ok(rec) = (*hl.list).cast::<ID3D12GraphicsCommandList4>() else {
        return;
    };
    // Title memory as this list's shaders find it.
    let mut title = None;
    crate::list::with_state(list.cast(), |hl, state| title = state.title_memory(hl));
    let Some((memory, heap, table)) = title else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                "hardware ray tracing (VICTORY_HWRT=2): a builder list without a view heap"
            )
        });
        return;
    };
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = new_state(&host.device);
    }
    let Some(state) = guard.as_mut() else { return };
    let frame = crate::frame::current();
    state.retired.retain(|(f, _)| frame < f + 8);
    take_headers(state);
    // SAFETY: an open list; the pass's objects and the heap outlive it.
    unsafe {
        rec.SetComputeRootSignature(&state.pass.root);
        rec.SetDescriptorHeaps(&[Some(heap.clone())]);
        rec.SetComputeRootShaderResourceView(1, memory.directory);
        rec.SetComputeRootDescriptorTable(4, table);
    }
    // What the title's builder just recorded is done before we read it.
    uav_barrier(&rec);
    let headers_gpu = {
        // SAFETY: a live buffer.
        unsafe { state.headers.0.GetGPUVirtualAddress() }
    };
    if !bottoms.is_empty() {
        // SAFETY: as above.
        unsafe {
            rec.SetPipelineState(&state.pass.header);
            rec.SetComputeRootUnorderedAccessView(2, headers_gpu);
            rec.SetComputeRootUnorderedAccessView(3, headers_gpu);
        }
        for &(dest, flags) in bottoms {
            let slot = state.next_slot;
            state.next_slot = (slot + 1) % HEADER_SLOTS;
            state.seq = state.seq.wrapping_add(1).max(1);
            let seq = state.seq;
            // (A slot taken again before its header came back: that fetch is lost.)
            state.pending.retain(|p| p.0 != slot);
            state.pending.push((slot, seq, dest, frame, flags));
            let words = [
                dest as u32,
                (dest >> 32) as u32,
                slot * HEADER_SLOT,
                seq,
                0,
                0,
                0,
                0,
            ];
            // SAFETY: as above.
            unsafe {
                rec.SetComputeRoot32BitConstants(0, 8, words.as_ptr().cast(), 0);
                rec.Dispatch(1, 1, 1);
            }
            COUNTS[FETCHED].fetch_add(1, Relaxed);
        }
    }
    build_ready(state, &device, &rec, frame);
    for &(dest, n) in tops {
        build_top(state, &device, &rec, dest, n);
    }
    uav_barrier(&rec);
    crate::list::with_state(list.cast(), |_, s| s.external_compute());
}

/// Headers that came back go to [`State::ready`].
fn take_headers(state: &mut State) {
    let base = state.headers.1;
    let mut i = 0;
    while i < state.pending.len() {
        let (slot, seq, dest, _, flags) = state.pending[i];
        // SAFETY: inside the mapping; the card writes it, we only read.
        let (words, got) = unsafe {
            let at = base.add((slot * HEADER_SLOT) as usize).cast::<u32>();
            let mut w = [0u32; 16];
            for (k, v) in w.iter_mut().enumerate() {
                *v = at.add(k).read_volatile();
            }
            (w, at.add(16).read_volatile())
        };
        if got == seq {
            state.pending.swap_remove(i);
            state.ready.retain(|r| r.0 != dest);
            state.ready.push((dest, words, flags));
        } else {
            i += 1;
        }
    }
    // (Fetches that never came back: their lists were not run.)
    let frame = crate::frame::current();
    state.pending.retain(|p| frame < p.3 + 64);
}

/// PC copies of the bottom levels whose headers came back, as many as the
/// input ring takes this frame.
fn build_ready(
    state: &mut State,
    device: &ID3D12Device5,
    rec: &ID3D12GraphicsCommandList4,
    frame: u64,
) {
    if state.ready.is_empty() {
        return;
    }
    if state.input_frame.1 != frame {
        state.input_frame = (0, frame);
    }
    let ready = std::mem::take(&mut state.ready);
    let mut later = Vec::new();
    let mut set_leaves = false;
    for (dest, w, build_flags) in ready {
        let (flags, leaves, to_elements) = (w[0], w[3], w[13]);
        let structure = flags & 0xffff == 6 && flags & (1 << 31) != 0 && flags & (1 << 24) == 0;
        if !structure || leaves == 0 || leaves > MOST_LEAVES {
            COUNTS[NOT_A_STRUCTURE].fetch_add(1, Relaxed);
            continue;
        }
        let geometry = u64::from(leaves) * 72;
        let input_bytes = geometry * 2;
        if state.input_frame.0 + input_bytes > INPUT / 3 {
            later.push((dest, w, build_flags));
            COUNTS[DEFERRED].fetch_add(1, Relaxed);
            continue;
        }
        let Some(input) = state.input.take(input_bytes) else {
            continue;
        };
        state.input_frame.0 += input_bytes;
        let geometries = [0u64, geometry].map(|off| D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: if off == 0 {
                D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE
            } else {
                D3D12_RAYTRACING_GEOMETRY_FLAG_NONE
            },
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: 0,
                    IndexFormat: DXGI_FORMAT_UNKNOWN,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: 0,
                    VertexCount: leaves * 6,
                    IndexBuffer: 0,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: input + off,
                        StrideInBytes: 12,
                    },
                },
            },
        });
        // A structure the title may update is made so ours may be too, and an
        // update of one whose leaves stayed where they were is one of ours.
        let updatable = build_flags & 1 != 0;
        let existing = state.blas.get(&dest).cloned();
        let refit = build_flags & 0x20 != 0
            && existing
                .as_ref()
                .is_some_and(|b| b.updatable && b.leaves == leaves && b.to_elements == to_elements);
        if build_flags & 0x20 != 0 && !refit {
            let why = match &existing {
                None => 0,
                Some(b) if !b.updatable => 1,
                Some(b) if b.leaves != leaves => 2,
                Some(_) => 3,
            };
            NOT_REFITTED[why].fetch_add(1, Relaxed);
        }
        let mut flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE;
        if updatable {
            flags |= D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE;
        }
        if refit {
            flags |= D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE;
        }
        let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            Flags: flags,
            NumDescs: 2,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: geometries.as_ptr(),
            },
        };
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: valid inputs and an out pointer.
        unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
        let bytes = info.ResultDataMaxSizeInBytes;
        if bytes == 0 {
            COUNTS[REFUSED].fetch_add(1, Relaxed);
            continue;
        }
        let old = existing.as_ref().map_or(0, |b| b.bytes);
        if !refit && state.live_bytes + bytes > BUDGET + old {
            COUNTS[NO_MEMORY].fetch_add(1, Relaxed);
            continue;
        }
        let scratch_bytes = if refit {
            info.UpdateScratchDataSizeInBytes
        } else {
            info.ScratchDataSizeInBytes
        };
        let Some(scratch) = state.scratch.take(scratch_bytes) else {
            continue;
        };
        let made = match (&existing, refit) {
            (Some(b), true) => Some((b.buffer.clone(), b.gpu, b.bytes)),
            _ => committed(
                device,
                bytes,
                D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
            )
            .map(|buffer| {
                // SAFETY: a live buffer.
                let gpu = unsafe { buffer.GetGPUVirtualAddress() };
                (buffer, gpu, bytes)
            }),
        };
        let Some((buffer, gpu, bytes)) = made else {
            COUNTS[NO_MEMORY].fetch_add(1, Relaxed);
            continue;
        };
        let counts_gpu = {
            // SAFETY: a live buffer.
            unsafe { state.counts.0.GetGPUVirtualAddress() }
        };
        // The leaves' triangles.
        let words = [
            dest as u32,
            (dest >> 32) as u32,
            leaves,
            to_elements,
            geometry as u32,
            0,
            0,
            0,
        ];
        // SAFETY: an open list; the pass and buffers outlive it.
        unsafe {
            if !set_leaves {
                rec.SetPipelineState(&state.pass.leaves);
                set_leaves = true;
            }
            rec.SetComputeRootUnorderedAccessView(2, input);
            rec.SetComputeRootUnorderedAccessView(3, counts_gpu);
            rec.SetComputeRoot32BitConstants(0, 8, words.as_ptr().cast(), 0);
            rec.Dispatch(leaves.div_ceil(64), 1, 1);
        }
        uav_barrier(rec);
        transition(
            rec,
            &state.input.buffer,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        );
        let build = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: gpu,
            Inputs: inputs,
            SourceAccelerationStructureData: if refit { gpu } else { 0 },
            ScratchAccelerationStructureData: scratch,
        };
        // SAFETY: an open list; inputs, scratch and destination are live.
        unsafe { rec.BuildRaytracingAccelerationStructure(&build, None) };
        transition(
            rec,
            &state.input.buffer,
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        uav_barrier(rec);
        if refit {
            COUNTS[REFITTED].fetch_add(1, Relaxed);
        } else {
            let blas = Arc::new(Blas {
                buffer,
                gpu,
                bytes,
                to_elements,
                leaves,
                updatable,
            });
            if let Some(old) = state.blas.insert(dest, blas) {
                state.live_bytes -= old.bytes.min(state.live_bytes);
                state.retired.push((frame, old));
            }
            state.live_bytes += bytes;
            state.table_dirty = true;
            COUNTS[BUILT].fetch_add(1, Relaxed);
        }
        COUNTS[LEAVES].fetch_add(u64::from(leaves), Relaxed);
    }
    state.ready.extend(later);
    // (The leaves pass bound its own views: the next pass binds again.)
    if set_leaves {
        // SAFETY: as above.
        unsafe { rec.SetPipelineState(&state.pass.header) };
    }
}

/// The table of bottom levels the instances pass reads: a new version when
/// it changed. Its byte in [`State::table`] and its rows.
fn table(state: &mut State) -> (u64, u32) {
    let rows = state.blas.len().min(TABLE_ROWS as usize) as u32;
    let version_bytes = u64::from(TABLE_ROWS) * 32;
    if state.table_dirty {
        state.table_version = (state.table_version + 1) % TABLE_VERSIONS;
        let at = u64::from(state.table_version) * version_bytes;
        // SAFETY: inside the mapping; the card reads versions in turn and
        // this one was last used TABLE_VERSIONS tables ago.
        unsafe {
            let row = state.table.1.add(at as usize).cast::<u32>();
            for (i, (&console, b)) in state.blas.iter().take(rows as usize).enumerate() {
                let r = row.add(i * 8);
                for (k, v) in [
                    console as u32,
                    (console >> 32) as u32,
                    b.gpu as u32,
                    (b.gpu >> 32) as u32,
                    b.to_elements,
                    b.leaves,
                    0,
                    0,
                ]
                .into_iter()
                .enumerate()
                {
                    r.add(k).write(v);
                }
            }
        }
        state.table_dirty = false;
    }
    (u64::from(state.table_version) * version_bytes, rows)
}

/// The PC copy of top level `dest`, of `n` instances.
fn build_top(
    state: &mut State,
    device: &ID3D12Device5,
    rec: &ID3D12GraphicsCommandList4,
    dest: u64,
    n: u32,
) {
    if n == 0 || n > 1 << 22 {
        return;
    }
    let (table_at, rows) = table(state);
    let inputs_for = |descs: u64| D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
        NumDescs: n,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
            InstanceDescs: descs,
        },
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: valid inputs and an out pointer.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs_for(0), &mut info) };
    if info.ResultDataMaxSizeInBytes == 0 {
        COUNTS[REFUSED].fetch_add(1, Relaxed);
        return;
    }
    let fits = state
        .tlas
        .get(&dest)
        .is_some_and(|t| t.capacity >= n && t.structure_bytes >= info.ResultDataMaxSizeInBytes);
    if !fits {
        let capacity = n.next_power_of_two().max(1024);
        let Some(descs) = committed(
            device,
            u64::from(capacity) * 64,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        ) else {
            return;
        };
        let bytes = info.ResultDataMaxSizeInBytes.next_power_of_two();
        let Some(structure) = committed(
            device,
            bytes,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        ) else {
            return;
        };
        crate::host::name(&structure, || {
            format!("hardware ray tracing (VICTORY_HWRT=2): top level {dest:#x}")
        });
        // SAFETY: live buffers.
        let (descs_gpu, gpu) = unsafe {
            (
                descs.GetGPUVirtualAddress(),
                structure.GetGPUVirtualAddress(),
            )
        };
        // (The old one stays alive until lists that name it are done: kept
        // with the retired bottom levels' frame rule by a short leak.)
        if let Some(old) = state.tlas.insert(
            dest,
            Tlas {
                descs,
                descs_gpu,
                capacity,
                structure,
                structure_bytes: bytes,
                gpu,
            },
        ) {
            std::mem::forget(old);
        }
    }
    let Some(scratch) = state.scratch.take(info.ScratchDataSizeInBytes) else {
        return;
    };
    let t = &state.tlas[&dest];
    // SAFETY: live buffers.
    let (table_gpu, counts_gpu) = unsafe {
        (
            state.table.0.GetGPUVirtualAddress() + table_at,
            state.counts.0.GetGPUVirtualAddress(),
        )
    };
    let _ = counts_gpu;
    let words = [
        dest as u32,
        (dest >> 32) as u32,
        n,
        rows,
        (u64::from(TABLE_ROWS) * 32 * u64::from(TABLE_VERSIONS) - table_at) as u32,
        0,
        0,
        0,
    ];
    // The counts sit past every table version: their byte from this one.
    // SAFETY: an open list; the pass and buffers outlive it.
    unsafe {
        rec.SetPipelineState(&state.pass.instances);
        rec.SetComputeRootUnorderedAccessView(2, t.descs_gpu);
        rec.SetComputeRootUnorderedAccessView(3, table_gpu);
        rec.SetComputeRoot32BitConstants(0, 8, words.as_ptr().cast(), 0);
        rec.Dispatch(n.div_ceil(64), 1, 1);
    }
    uav_barrier(rec);
    transition(
        rec,
        &t.descs,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
    );
    let build = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
        DestAccelerationStructureData: t.gpu,
        Inputs: inputs_for(t.descs_gpu),
        SourceAccelerationStructureData: 0,
        ScratchAccelerationStructureData: scratch,
    };
    // SAFETY: an open list; inputs, scratch and destination are live.
    unsafe { rec.BuildRaytracingAccelerationStructure(&build, None) };
    transition(
        rec,
        &t.descs,
        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    );
    uav_barrier(rec);
    COUNTS[TOPS].fetch_add(1, Relaxed);
    COUNTS[INSTANCES].fetch_add(u64::from(n), Relaxed);
    note_recent(dest, t.gpu);
}

/// Top levels built most recently, newest first: the title's address and
/// the PC copy's. A program traced with `RayQuery` is given these
/// (`victory_shader::emit::SLOT_RTAS`).
static RECENT: Mutex<[(u64, u64); victory_shader::emit::RTAS_SLOTS as usize]> =
    Mutex::new([(0, 0); victory_shader::emit::RTAS_SLOTS as usize]);

/// PC top-level slot `k` ([`RECENT`]): the title's top level's address and
/// the PC copy's (0 and the newest PC copy's where the slot is empty, so
/// the root view is never left unset).
pub(crate) fn rtas_slot(k: u8) -> (u64, u64) {
    let recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    match recent.get(usize::from(k)) {
        Some(&(console, gpu)) if console != 0 => (console, gpu),
        _ => (0, recent[0].1),
    }
}

/// Where programs traced with `RayQuery` count their rays
/// (`victory_shader::emit::SLOT_RTAS_STATS`): dwords 16 and 17 of the
/// counts buffer.
pub(crate) fn stats_gpu() -> u64 {
    let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: a live buffer.
    guard
        .as_ref()
        .map_or(0, |s| unsafe { s.counts.0.GetGPUVirtualAddress() } + 64)
}

fn note_recent(console: u64, gpu: u64) {
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let at = recent
        .iter()
        .position(|r| r.0 == console)
        .unwrap_or(recent.len() - 1);
    recent[..=at].rotate_right(1);
    recent[0] = (console, gpu);
}

/// The line with the frame line.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    let take = |i: usize| COUNTS[i].swap(0, Relaxed) as f64 / frames.max(1.0);
    let (structures, mb, ready, pending, tops, on_card) = {
        let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(s) => {
                // SAFETY: inside the counts mapping; the card adds to it.
                let c = unsafe {
                    let p = s.counts.1.cast::<u32>();
                    [
                        p.read_volatile(),
                        p.add(1).read_volatile(),
                        p.add(2).read_volatile(),
                    ]
                };
                // (And the rays, taken back to 0.)
                // SAFETY: as above.
                let rays = unsafe {
                    let p = s.counts.1.cast::<u32>().add(16);
                    let r = [p.read_volatile(), p.add(1).read_volatile()];
                    p.write_volatile(0);
                    p.add(1).write_volatile(0);
                    r
                };
                RAYS[0].fetch_add(u64::from(rays[0]), Relaxed);
                RAYS[1].fetch_add(u64::from(rays[1]), Relaxed);
                (
                    s.blas.len(),
                    s.live_bytes >> 20,
                    s.ready.len(),
                    s.pending.len(),
                    s.tlas.len(),
                    c,
                )
            }
            None => (0, 0, 0, 0, 0, [0; 3]),
        }
    };
    // (The instances pass's counts, past the table versions, and the
    // bottom levels of the first instances that had no PC copy: whether we
    // have one now, are waiting for its header, or never heard of it.)
    let (inst, missing) = {
        let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map_or(([0u32; 2], [0usize; 4]), |s| {
            // SAFETY: inside the table mapping, past the versions.
            unsafe {
                let p = s.table.1.add((u64::from(TABLE_ROWS) * 32 * u64::from(TABLE_VERSIONS)) as usize).cast::<u32>();
                let n = p.add(2).read_volatile().min(64) as usize;
                let mut kinds = [0usize; 4];
                for i in 0..n {
                    let a = u64::from(p.add(4 + 2 * i).read_volatile()) | u64::from(p.add(5 + 2 * i).read_volatile()) << 32;
                    let k = if s.blas.contains_key(&a) {
                        0
                    } else if s.pending.iter().any(|q| q.2 == a) || s.ready.iter().any(|r| r.0 == a) {
                        1
                    } else {
                        2
                    };
                    kinds[k] += 1;
                    static SAID: AtomicU64 = AtomicU64::new(0);
                    if k == 2 && SAID.fetch_add(1, Relaxed) < 16 {
                        let near = s.blas.range(..=a).next_back().map(|(&b, x)| (b, x.bytes));
                        tracing::info!(blas = format_args!("{a:#x}"), nearest_below = ?near.map(|(b, n)| format!("{b:#x}+{n:#x}")), "hardware ray tracing (VICTORY_HWRT=2): an instance names a bottom level we never saw built");
                    }
                }
                kinds[3] = n;
                p.add(2).write_volatile(0);
                ([p.read_volatile(), p.add(1).read_volatile()], kinds)
            }
        })
    };
    tracing::info!(
        "hardware ray tracing (VICTORY_HWRT=2): per frame {:.0} rays traced with RayQuery, {:.0} left to the program's walk; {:.1} bottom-level builds and {:.1} updates of the title's, {:.1} updates refitted ({:?} not: no copy, not updatable, other count, other place); {:.1} headers fetched, {:.1} bottom levels built ({:.0} leaves), {:.1} not a structure, {:.1} deferred, {:.1} refused, {:.1} out of memory, {:.1} copies named; {:.1} top levels ({:.0} instances); {structures} bottom levels ({mb} MB), {tops} top levels, {ready} waiting, {pending} on their way; since the start {} leaves skipped (empty or ignored), {} opaque and {} other triangles made, {} instances with a PC copy and {} without (of {} sampled since the last line: {} built since, {} waiting, {} never seen)",
        RAYS[0].swap(0, Relaxed) as f64 / frames.max(1.0),
        RAYS[1].swap(0, Relaxed) as f64 / frames.max(1.0),
        take(FRESH),
        take(UPDATES),
        take(REFITTED),
        NOT_REFITTED
            .iter()
            .map(|a| a.swap(0, Relaxed))
            .collect::<Vec<_>>(),
        take(FETCHED),
        take(BUILT),
        take(LEAVES),
        take(NOT_A_STRUCTURE),
        take(DEFERRED),
        take(REFUSED),
        take(NO_MEMORY),
        take(ALIASED),
        take(TOPS),
        take(INSTANCES),
        on_card[0],
        on_card[1],
        on_card[2],
        inst[0],
        inst[1],
        missing[3],
        missing[0],
        missing[1],
        missing[2],
    );
}
