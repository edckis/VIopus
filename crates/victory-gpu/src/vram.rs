//! LOCAL TESTING ONLY (branch `re-pool`, never pushed): the title's
//! write-combined graphics memory in the card's own memory, which the CPU
//! maps through the resizable BAR (`VICTORY_WC_VRAM=1`).
//!
//! On the console, memory the title commits as write-combined (protection
//! 0x400) is memory its CPU writes and does not read back (a read crosses to
//! memory uncached there too). Here such an allocation of 64 MB or more is a
//! heap of `D3D12_HEAP_TYPE_GPU_UPLOAD` mapped for the CPU: the title's
//! stores go straight to the card's memory (22 GB/s measured), shaders read
//! it there (10 times what they read from the PC's memory), and title
//! buffers and windows in it are buffers placed in that heap: no host copy,
//! no tracking, no copy-back. A read by the CPU of it is some 10 MB/s.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;

use crate::inplace::Placed;

struct Region {
    start: u64,
    len: u64,
    heap: ID3D12Heap,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Region {}

static REGIONS: Mutex<Vec<Region>> = Mutex::new(Vec::new());
/// Since the start: allocations made in the card's memory, their bytes,
/// buffers placed in them, refusals.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// `VICTORY_WC_VRAM=1`.
pub fn on() -> bool {
    mode() > 0
}

/// `VICTORY_WC_VRAM`: 1 only where the title takes the address, 2 wherever
/// the driver maps it (the title already has memory above 1 TB elsewhere).
fn mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| std::env::var("VICTORY_WC_VRAM").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

/// The title commits `size` bytes of write-combined graphics memory: an
/// address in the card's memory the CPU maps, or None (the caller allocates
/// as before). `highest`: the last address the title takes.
pub fn title_alloc(size: usize, highest: usize) -> Option<usize> {
    if !on() || size < 64 << 20 {
        return None;
    }
    if mode() == 3 {
        // Control: the PC's memory, but as high as the driver maps the card's.
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let mut at = 0x283_0000_0000usize;
        for _ in 0..64 {
            // SAFETY: committed memory at a free address, or null.
            let got = unsafe { VirtualAlloc(at as *const _, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
            if got != 0 {
                tracing::info!(at = format_args!("{got:#x}"), mb = size >> 20, "LOCAL control: write-combined title memory in the PC's memory, as high as the card's would be");
                return Some(got);
            }
            at += 1 << 32;
        }
        return None;
    }
    let host = crate::host::host()?;
    if !host.mapped_card_memory() {
        return None;
    }
    let size = (size as u64).next_multiple_of(1 << 16);
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: size,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.ok().and(heap) else {
        STATS[3].fetch_add(1, Ordering::Relaxed);
        tracing::warn!(size, "LOCAL write-combined memory in the card's: no heap");
        return None;
    };
    let whole = match place(&host.device, &heap, 0, size) {
        Ok(b) => b,
        Err(e) => {
            STATS[3].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(size, error = %e, "LOCAL write-combined memory in the card's: no buffer over the heap");
            return None;
        }
    };
    let mut data = std::ptr::null_mut();
    // The driver picks where the mapping goes; the title takes addresses up
    // to `highest` only. Every free range above it is reserved for the time of
    // the mapping, so that the driver can only pick one below.
    let blocked = block_above(highest);
    // SAFETY: a buffer in a CPU-visible heap.
    let mapped = unsafe { whole.Map(0, None, Some(&mut data)) };
    unblock(blocked);
    if let Err(e) = mapped {
        STATS[3].fetch_add(1, Ordering::Relaxed);
        tracing::warn!(size, error = %e, "LOCAL write-combined memory in the card's: not mapped");
        return None;
    }
    let at = data as usize;
    if at == 0 || (mode() < 2 && at + size as usize > highest) {
        STATS[3].fetch_add(1, Ordering::Relaxed);
        tracing::warn!(at = format_args!("{at:#x}"), size, highest = format_args!("{highest:#x}"), "LOCAL write-combined memory in the card's: mapped above what the title takes");
        return None;
    }
    crate::host::name(&whole, || format!("LOCAL title write-combined memory {at:#x}+{size:#x} in the card's"));
    // The whole buffer stays mapped for good (the title's memory).
    std::mem::forget(whole);
    REGIONS.lock().unwrap_or_else(|e| e.into_inner()).push(Region { start: at as u64, len: size, heap });
    STATS[0].fetch_add(1, Ordering::Relaxed);
    STATS[1].fetch_add(size, Ordering::Relaxed);
    tracing::info!(at = format_args!("{at:#x}"), mb = size >> 20, "LOCAL write-combined title memory in the card's memory, mapped for the CPU");
    Some(at)
}

/// Reserves every free range of the address space above `highest`; their
/// addresses.
fn block_above(highest: usize) -> Vec<usize> {
    use windows_sys::Win32::System::Memory::{MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualAlloc, VirtualQuery};
    let mut taken = Vec::new();
    let mut at = (highest + 1).next_multiple_of(1 << 16);
    while at < (1usize << 47) {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        if unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) } == 0 {
            break;
        }
        let (base, size) = (info.BaseAddress as usize, info.RegionSize);
        if info.State == MEM_FREE {
            let from = base.max(at).next_multiple_of(1 << 16);
            let end = base + size;
            if end > from {
                // SAFETY: a reservation of free address space.
                let got = unsafe { VirtualAlloc(from as *const _, end - from, MEM_RESERVE, PAGE_NOACCESS) } as usize;
                if got != 0 {
                    taken.push(got);
                }
            }
        }
        at = base + size.max(1 << 16);
    }
    taken
}

fn unblock(taken: Vec<usize>) {
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
    for at in taken {
        // SAFETY: our own reservations.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
    }
}

/// A buffer of `size` bytes at `offset` of a heap of ours (not shared across
/// adapters, unlike `crate::inplace::place`'s).
fn place(device: &ID3D12Device, heap: &ID3D12Heap, offset: u64, size: u64) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut placed: Option<ID3D12Resource> = None;
    // SAFETY: plain creation in a live heap.
    unsafe { device.CreatePlacedResource(heap, offset, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut placed)? };
    placed.ok_or_else(windows::core::Error::empty)
}

/// Whether `[start, start + len)` lies in such memory.
pub(crate) fn contains(start: u64, len: u64) -> bool {
    REGIONS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|r| r.start <= start && start + len <= r.start + r.len)
}

/// Title memory `[start, start + len)` in such memory: a buffer placed there.
pub(crate) fn place_for(start: u64, len: u64) -> Option<Placed> {
    if !on() {
        return None;
    }
    let regions = REGIONS.lock().unwrap_or_else(|e| e.into_inner());
    let r = regions.iter().find(|r| r.start <= start && start + len.max(1) <= r.start + r.len)?;
    let host = crate::host::host()?;
    let at = (start - r.start) & !0xffff;
    let end = (start + len.max(1) - r.start).next_multiple_of(1 << 16).min(r.len);
    let buffer = place(&host.device, &r.heap, at, end - at).ok()?;
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() } + (start - r.start - at);
    STATS[2].fetch_add(1, Ordering::Relaxed);
    Some(Placed { buffer, heap: r.heap.clone(), gpu, bias: start - r.start - at })
}

/// Since the start: (allocations, bytes, buffers placed, refusals).
pub fn stats() -> [u64; 4] {
    STATS.each_ref().map(|s| s.load(Ordering::Relaxed))
}
