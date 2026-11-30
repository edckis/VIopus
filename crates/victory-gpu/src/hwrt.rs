//! The hardware ray-tracing port, part 1 (`VICTORY_HWRT=1`, off by
//! default): a PC copy of every bottom-level structure the title builds,
//! made by the host's own builder next to the console's.
//!
//! The title builds its structures through its own builder DLL
//! (`XboxBvhBuilder.dll`, watched in `victory_hle::modules::bvh_builder`),
//! whose batched build takes the PC API's build descriptions. For each
//! bottom-level one, the same geometry goes to the host's builder: the
//! vertex, index and transform data are title buffers, read through their
//! host copies ([`crate::shadow`]), brought up to date for the list. The PC
//! structure is kept under the console structure's address, so an update
//! of that structure updates ours, and a copy (compaction) names ours too.
//!
//! Nothing reads these structures yet: this part counts what is built, what
//! could not be (a buffer with no copy, a format the host refuses), and the
//! memory it takes. Top-level structures and the traversal come next.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

/// Whether the port builds (`VICTORY_HWRT=1`).
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT").is_some_and(|v| v == "1"))
}

/// Bytes of the scratch ring the builds use in turn. A build's scratch is
/// free again once the card is past it; a frame's builds use some tens of
/// megabytes, and the card is never more than a few frames behind.
const SCRATCH: u64 = 512 << 20;

/// Bytes all PC structures may take together (live, retired included).
const BUDGET: u64 = 2 << 30;

/// A PC structure.
struct Built {
    /// Held: the structure's memory.
    #[allow(dead_code)]
    buffer: ID3D12Resource,
    gpu: u64,
    bytes: u64,
    /// Whether it may be updated (built with `ALLOW_UPDATE`).
    updatable: bool,
}

struct State {
    /// By the title's structure address.
    structures: HashMap<u64, std::sync::Arc<Built>>,
    /// Structures replaced, kept until the frame they were last used in is
    /// long done: (frame, structure).
    retired: Vec<(u64, std::sync::Arc<Built>)>,
    scratch: Option<(ID3D12Resource, u64)>,
    /// The ring's next free byte.
    next: u64,
}

// SAFETY: free-threaded D3D12 objects.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Counts since the last line: built, updated, refused because a buffer has
/// no copy, refused by the host, copies named, bytes of structures live.
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
const BUILT: usize = 0;
const UPDATED: usize = 1;
const NO_COPY: usize = 2;
const REFUSED: usize = 3;
const COPIED: usize = 4;
const LIVE_BYTES: usize = 5;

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

/// `bytes` of the scratch ring, aligned as builds need.
fn scratch(state: &mut State, device: &ID3D12Device, bytes: u64) -> Option<u64> {
    if state.scratch.is_none() {
        let buffer = committed(device, SCRATCH, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
        crate::host::name(&buffer, || "hardware ray tracing: build scratch".to_owned());
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        state.scratch = Some((buffer, gpu));
    }
    let bytes = bytes.next_multiple_of(256);
    if bytes > SCRATCH {
        return None;
    }
    if state.next + bytes > SCRATCH {
        state.next = 0;
    }
    let at = state.next;
    state.next += bytes;
    state.scratch.as_ref().map(|(_, gpu)| gpu + at)
}

/// The title's geometry description (56 bytes) with its addresses turned
/// into host ones, the copies brought up to date for `list`. `None`: a
/// buffer the host has no copy of.
///
/// # Safety
/// `g` points at a geometry description the title passes.
unsafe fn host_geometry(
    list: &crate::host::HostList,
    g: *const u8,
) -> Option<D3D12_RAYTRACING_GEOMETRY_DESC> {
    // SAFETY: the PC API's layout, which the title's builder takes.
    let mut desc: D3D12_RAYTRACING_GEOMETRY_DESC =
        unsafe { g.cast::<D3D12_RAYTRACING_GEOMETRY_DESC>().read_unaligned() };
    if desc.Type != D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
        return None;
    }
    // SAFETY: the union holds triangles for this type.
    let t = unsafe { &mut desc.Anonymous.Triangles };
    let at = |address: u64, len: u64| -> Option<u64> {
        if address == 0 {
            return Some(0);
        }
        let copy = crate::shadow::find(address, len.max(2))?;
        // Within the title buffer, and within the host buffer itself: a
        // window copy is narrower than the title buffer it lies over.
        if copy.left(address) < len || copy.offset(address) + len > copy.width() {
            return None;
        }
        copy.refresh(list, address, len);
        let host = copy.gpu(address);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 48 {
            let (start, length) = copy.span();
            tracing::info!(
                title = format_args!("{address:#x}+{len:#x}"),
                host = format_args!("{host:#x}..{:#x}", host + len),
                copy = format_args!("{start:#x}+{length:#x}"),
                in_place = copy.in_place(),
                width = copy.width(),
                "hardware ray tracing: a build input"
            );
        }
        Some(host)
    };
    // An index format named typeless (R16_TYPELESS, more than half of the
    // title's geometries) is not a list of indices: the buffer holds a
    // packed stream (a count with the top bit set, the triangle and vertex
    // counts, then byte-coded triangles; read 2026-11-29 with
    // `VICTORY_HWRT_CHECK=1`), which the console's builder takes and no PC
    // builder does. Until it is unpacked into indices such a geometry's
    // structure is left to the title. (Before this it counted as "no
    // indices" and its address went to the host untranslated: under
    // vkd3d-proton/RADV a page fault and a lost device.)
    let typeless =
        t.IndexFormat == DXGI_FORMAT_R16_TYPELESS || t.IndexFormat == DXGI_FORMAT_R32_TYPELESS;
    if typeless && std::env::var_os("VICTORY_HWRT_TYPELESS_AS_UINT").is_none() {
        PACKED.fetch_add(1, Relaxed);
        return None;
    }
    if t.IndexFormat == DXGI_FORMAT_R16_TYPELESS {
        t.IndexFormat = DXGI_FORMAT_R16_UINT;
    } else if t.IndexFormat == DXGI_FORMAT_R32_TYPELESS {
        t.IndexFormat = DXGI_FORMAT_R32_UINT;
    }
    let index_bytes = match t.IndexFormat {
        DXGI_FORMAT_R16_UINT => 2,
        DXGI_FORMAT_R32_UINT => 4,
        DXGI_FORMAT_UNKNOWN => 0,
        // An index format the host does not know: left to the title.
        _ => return None,
    };
    if index_bytes == 0 {
        t.IndexBuffer = 0;
        t.IndexCount = 0;
    }
    // `VICTORY_HWRT_CHECK=1` (diagnostics, off): the indices are read from
    // the title's memory and the largest set against the vertex count the
    // title gave; logged where a vertex lies past it, or past the host
    // buffer. `2` also leaves such a geometry's structure to the title
    // alone. The console's builder does not mind an index past the count;
    // a PC driver reads the vertex wherever it lies (under RADV a page
    // fault and a lost device when that is outside the buffer).
    let check = check_level();
    if check != 0 {
        let seen = note_format(
            t.VertexFormat.0,
            t.IndexFormat.0,
            t.VertexBuffer.StrideInBytes,
        );
        let top = if index_bytes != 0 {
            top_index(t.IndexBuffer, t.IndexCount, index_bytes)
        } else {
            Some(t.VertexCount.saturating_sub(1))
        };
        let (vb, stride, count) = (
            t.VertexBuffer.StartAddress,
            t.VertexBuffer.StrideInBytes,
            t.VertexCount,
        );
        let room = crate::shadow::find(vb, 2)
            .map(|c| c.left(vb).min(c.width().saturating_sub(c.offset(vb))));
        let bad = match (top, room) {
            (Some(top), Some(room)) => top >= count || u64::from(top) * stride + 12 > room,
            (None, _) => index_bytes != 0 && t.IndexCount != 0,
            _ => false,
        };
        CHECK_KIND[usize::from(typeless) * 2 + usize::from(bad)].fetch_add(1, Relaxed);
        if bad {
            CHECK_BAD.fetch_add(1, Relaxed);
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 64 {
                let mut words = [0u16; 24];
                let mut got = 0usize;
                // SAFETY: our own process; a range not there fails.
                unsafe {
                    windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
                        windows_sys::Win32::System::Threading::GetCurrentProcess(),
                        t.IndexBuffer as *const _,
                        words.as_mut_ptr().cast(),
                        48,
                        &mut got,
                    )
                };
                tracing::warn!(
                    words = format_args!("{words:04x?}"),
                    "hardware ray tracing (VICTORY_HWRT_CHECK): the first index words"
                );
                tracing::warn!(
                    top = ?top, vertices = count, indices = t.IndexCount, index_bytes, stride, room = ?room,
                    format = t.VertexFormat.0, vb = format_args!("{vb:#x}"), ib = format_args!("{:#x}", t.IndexBuffer),
                    "hardware ray tracing (VICTORY_HWRT_CHECK): a geometry reads past its vertices"
                );
            }
            if check >= 2 {
                return None;
            }
        } else {
            CHECK_OK.fetch_add(1, Relaxed);
        }
        let _ = seen;
    }
    t.Transform3x4 = at(t.Transform3x4, 48)?;
    if index_bytes != 0 {
        t.IndexBuffer = at(t.IndexBuffer, u64::from(t.IndexCount) * index_bytes)?;
    }
    let stride = t.VertexBuffer.StrideInBytes;
    let span = u64::from(t.VertexCount.max(1) - 1) * stride + 12;
    t.VertexBuffer.StartAddress = at(t.VertexBuffer.StartAddress, span)?;
    Some(desc)
}

/// `VICTORY_HWRT_CHECK` (see [`host_geometry`]).
fn check_level() -> u32 {
    static L: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *L.get_or_init(|| {
        std::env::var("VICTORY_HWRT_CHECK")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    })
}

/// `VICTORY_HWRT_DRY=1` (diagnostics, off): everything but the build call
/// itself, to tell a fault of the builds from one of what surrounds them.
fn dry() -> bool {
    static L: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *L.get_or_init(|| std::env::var_os("VICTORY_HWRT_DRY").is_some_and(|v| v == "1"))
}

static CHECK_BAD: AtomicU64 = AtomicU64::new(0);
static CHECK_OK: AtomicU64 = AtomicU64::new(0);
/// Geometries left to the title for their packed index stream.
static PACKED: AtomicU64 = AtomicU64::new(0);
/// By index format as the title named it: UINT fine, UINT past, typeless fine, typeless past.
static CHECK_KIND: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Logs each (vertex format, index format, stride) the first time it is seen.
fn note_format(vertex: i32, index: i32, stride: u64) -> bool {
    static SEEN: Mutex<Vec<(i32, i32, u64)>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.contains(&(vertex, index, stride)) {
        return false;
    }
    seen.push((vertex, index, stride));
    tracing::info!(
        vertex,
        index,
        stride,
        "hardware ray tracing (VICTORY_HWRT_CHECK): a new geometry format"
    );
    true
}

/// The largest index of `count` at `address` in the title's memory; `None`
/// where it cannot be read.
fn top_index(address: u64, count: u32, bytes: u64) -> Option<u32> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if address == 0 || count == 0 || count > 1 << 26 {
        return None;
    }
    let mut data = vec![0u8; count as usize * bytes as usize];
    let mut got = 0usize;
    // SAFETY: our own process, a buffer of the size given; a range that is
    // not there fails instead of faulting.
    if unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            data.as_mut_ptr().cast(),
            data.len(),
            &mut got,
        )
    } == 0
    {
        return None;
    }
    if got != data.len() {
        return None;
    }
    Some(if bytes == 2 {
        data.chunks_exact(2)
            .map(|c| u32::from(u16::from_le_bytes([c[0], c[1]])))
            .max()
            .unwrap_or(0)
    } else {
        data.chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .max()
            .unwrap_or(0)
    })
}

/// The title's batched build on `list`: `count` elements of 80 bytes, a
/// build description first. Called before the title's builder records its
/// own, so the vertices the list wrote before are there for both.
///
/// # Safety
/// `list` is one of our lists and `descs` the title's elements.
pub unsafe fn batched(list: *const std::ffi::c_void, count: u32, descs: *const u8) {
    if !on() || descs.is_null() {
        return;
    }
    let why = |w: &'static str| {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                why = w,
                "hardware ray tracing: a batched build was left to the title alone"
            )
        });
    };
    // With thin lists (`VICTORY_THIN=1`) the title's list only writes its
    // calls down; the host list behind its current position is ours to
    // record into once what came before is translated.
    // SAFETY: the same list (or ours behind it) and the title's elements.
    if crate::external::on_host_list(list.cast(), |back| unsafe {
        batched_on(back.cast(), count, descs)
    })
    .is_none()
    {
        why("no host list at the list's current position");
    }
}

/// [`batched`] on the host side of the list (see `external::on_host_list`).
unsafe fn batched_on(list: *const std::ffi::c_void, count: u32, descs: *const u8) {
    let why = |w: &'static str| {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                why = w,
                "hardware ray tracing: a batched build was left to the title alone"
            )
        });
    };
    let Some(hl) = crate::list::host_list(list.cast()) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| crate::list::describe(list.cast()));
        return why("the list has no host list");
    };
    let Some(host) = crate::host::host() else {
        return why("no host");
    };
    let Ok(device) = host.device.cast::<ID3D12Device5>() else {
        return why("the device has no ray tracing (ID3D12Device5)");
    };
    let Ok(rec) = (*hl.list).cast::<ID3D12GraphicsCommandList4>() else {
        return why("the list has no ray tracing (ID3D12GraphicsCommandList4)");
    };
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(|| State {
        structures: HashMap::new(),
        retired: Vec::new(),
        scratch: None,
        next: 0,
    });
    let now = crate::frame::current();
    // `VICTORY_HWRT_KEEP=<frames>` (diagnostics; 8 unset): how long a
    // replaced structure is kept. A list recorded now may run frames
    // later, and one that still builds into a freed structure faults.
    static KEEP: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let keep_frames = *KEEP.get_or_init(|| {
        std::env::var("VICTORY_HWRT_KEEP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8)
    });
    state.retired.retain(|(frame, b)| {
        let keep = frame + keep_frames > now;
        if !keep && std::sync::Arc::strong_count(b) == 1 {
            COUNTS[LIVE_BYTES].fetch_sub(b.bytes, Relaxed);
        }
        keep
    });
    // Every 256 calls, the state: the frame-rate line stops while the title
    // loads, when most structures are made.
    static CALLS: AtomicU64 = AtomicU64::new(0);
    if CALLS.fetch_add(1, Relaxed).is_multiple_of(256) {
        tracing::info!(
            structures = state.structures.len(),
            retired = state.retired.len(),
            mb = COUNTS[LIVE_BYTES].load(Relaxed) >> 20,
            built = COUNTS[BUILT].load(Relaxed),
            refused = COUNTS[REFUSED].load(Relaxed),
            no_copy = COUNTS[NO_COPY].load(Relaxed),
            "hardware ray tracing: state"
        );
    }
    let mut any = false;
    for i in 0..count as usize {
        // SAFETY: as the caller says.
        let title = unsafe {
            descs
                .add(80 * i)
                .cast::<D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC>()
                .read_unaligned()
        };
        if title.Inputs.Type != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL {
            continue;
        }
        // SAFETY: the description's geometries, as the title's builder reads them.
        let geometries: Option<Vec<D3D12_RAYTRACING_GEOMETRY_DESC>> = (0..title.Inputs.NumDescs
            as usize)
            .map(|k| unsafe {
                let g = if title.Inputs.DescsLayout == D3D12_ELEMENTS_LAYOUT_ARRAY {
                    (title.Inputs.Anonymous.pGeometryDescs as *const u8).add(56 * k)
                } else {
                    *(title.Inputs.Anonymous.ppGeometryDescs as *const *const u8).add(k)
                };
                if g.is_null() {
                    None
                } else {
                    host_geometry(hl, g)
                }
            })
            .collect();
        let Some(geometries) = geometries else {
            COUNTS[NO_COPY].fetch_add(1, Relaxed);
            continue;
        };
        // Updates of ours where we have a structure to update; else a build.
        let mut flags = title.Inputs.Flags;
        let update =
            flags.contains(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE);
        let source = if update {
            state
                .structures
                .get(&title.SourceAccelerationStructureData)
                .cloned()
        } else {
            None
        };
        let update = update && source.as_ref().is_some_and(|s| s.updatable);
        if !update {
            flags &= !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE;
        }
        // Compaction is the title's business: ours stays full size.
        flags &= !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION;
        let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            Flags: flags,
            NumDescs: geometries.len() as u32,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: geometries.as_ptr(),
            },
        };
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: valid inputs.
        unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
        // A structure of more than 64 MB is not one the title builds (its
        // largest is about 10 MB): bad input. And all of ours together stay
        // under a budget.
        let live = COUNTS[LIVE_BYTES].load(Relaxed);
        if info.ResultDataMaxSizeInBytes == 0
            || info.ResultDataMaxSizeInBytes > 64 << 20
            || live > BUDGET
        {
            COUNTS[REFUSED].fetch_add(1, Relaxed);
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    bytes = info.ResultDataMaxSizeInBytes,
                    live,
                    structures = state.structures.len(),
                    "hardware ray tracing: a build refused (too large, or over the budget)"
                )
            });
            continue;
        }
        let dest = title.DestAccelerationStructureData;
        // Ours for `dest`: the source, updated in place; the one there, if
        // big enough; else a new one.
        let target = match (&source, state.structures.get(&dest)) {
            (Some(s), _) if update && title.SourceAccelerationStructureData == dest => {
                Some(s.clone())
            }
            (_, Some(b)) if b.bytes >= info.ResultDataMaxSizeInBytes => Some(b.clone()),
            _ => None,
        };
        let target = match target {
            Some(t) => t,
            None => {
                let Some(buffer) = committed(
                    &device.cast().expect("a device"),
                    info.ResultDataMaxSizeInBytes,
                    D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
                ) else {
                    COUNTS[REFUSED].fetch_add(1, Relaxed);
                    continue;
                };
                // SAFETY: a live buffer.
                let gpu = unsafe { buffer.GetGPUVirtualAddress() };
                COUNTS[LIVE_BYTES].fetch_add(info.ResultDataMaxSizeInBytes, Relaxed);
                std::sync::Arc::new(Built {
                    buffer,
                    gpu,
                    bytes: info.ResultDataMaxSizeInBytes,
                    updatable: flags
                        .contains(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE),
                })
            }
        };
        let need = if update {
            info.UpdateScratchDataSizeInBytes
        } else {
            info.ScratchDataSizeInBytes
        };
        let Some(scratch_at) = scratch(state, &host.device, need) else {
            COUNTS[REFUSED].fetch_add(1, Relaxed);
            continue;
        };
        let build = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: target.gpu,
            Inputs: inputs,
            SourceAccelerationStructureData: if update {
                source.as_ref().map_or(0, |s| s.gpu)
            } else {
                0
            },
            ScratchAccelerationStructureData: scratch_at,
        };
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 24 {
            tracing::info!(
                dest = format_args!("{:#x}+{:#x}", target.gpu, target.bytes),
                scratch = format_args!("{scratch_at:#x}+{need:#x}"),
                source = format_args!("{:#x}", build.SourceAccelerationStructureData),
                geometries = geometries.len(),
                update,
                "hardware ray tracing: a build"
            );
        }
        // SAFETY: a valid description; the buffers live while the list may run
        // (kept here, and retired ones for some frames).
        if !dry() {
            unsafe { rec.BuildRaytracingAccelerationStructure(&build, None) };
        }
        any = true;
        COUNTS[if update { UPDATED } else { BUILT }].fetch_add(1, Relaxed);
        if let Some(old) = state.structures.insert(dest, target.clone())
            && !std::sync::Arc::ptr_eq(&old, &target)
        {
            state.retired.push((now, old));
        }
    }
    if any {
        // Builds after these may read them (updates, top levels).
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        // SAFETY: a global UAV barrier.
        unsafe { rec.ResourceBarrier(&[barrier]) };
        // What the list had bound for compute is to be bound again.
        crate::list::with_state(list.cast(), |_, state| state.external_compute());
    }
}

/// The title's structure copy (compaction): ours under `source` is now also
/// under `dest`.
pub fn copied(dest: u64, source: u64) {
    if !on() {
        return;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = guard.as_mut() {
        // The title builds in a work area and copies the result to where it
        // keeps it (compaction): ours moves with it, and the work area's
        // next build makes a new one.
        if let Some(b) = state.structures.remove(&source) {
            if let Some(old) = state.structures.insert(dest, b) {
                state.retired.push((crate::frame::current(), old));
            }
            COUNTS[COPIED].fetch_add(1, Relaxed);
        }
    }
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    if check_level() != 0 {
        tracing::info!(
            ok = CHECK_OK.load(Relaxed),
            past = CHECK_BAD.load(Relaxed),
            uint_ok = CHECK_KIND[0].load(Relaxed),
            uint_past = CHECK_KIND[1].load(Relaxed),
            typeless_ok = CHECK_KIND[2].load(Relaxed),
            typeless_past = CHECK_KIND[3].load(Relaxed),
            "hardware ray tracing (VICTORY_HWRT_CHECK): geometries so far"
        );
    }
    tracing::info!(
        packed = PACKED.load(Relaxed),
        "hardware ray tracing: geometries with a packed index stream left to the title, so far"
    );
    let take = |i: usize| COUNTS[i].swap(0, Relaxed) as f64 / frames;
    let structures = STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |s| s.structures.len());
    tracing::info!(
        "hardware ray tracing (VICTORY_HWRT=1): per frame {:.1} bottom-level structures built, {:.1} updated, {:.1} with a buffer that has no copy, {:.1} refused, {:.1} copies named; {} structures, {} MB made so far",
        take(BUILT),
        take(UPDATED),
        take(NO_COPY),
        take(REFUSED),
        take(COPIED),
        structures,
        COUNTS[LIVE_BYTES].load(Relaxed) >> 20,
    );
}
