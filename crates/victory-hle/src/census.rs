//! LOCAL TESTING ONLY (branch `re-pool`, never pushed): which code of the
//! title writes its graphics memory (`VICTORY_CENSUS=1`).
//!
//! Every 2 s one 64 KiB block in 16 of the title's committed graphics memory
//! (the allocations `xmem` reports here) is made read-only, a different 16th
//! each time; the first write to such a block faults, and the handler notes
//! the writing instruction and its two callers (`module+rva`), gives the
//! block its write access back and lets the write go on. Every 10 s the sites
//! that wrote the most blocks are logged, with the allocation they wrote in.
//! The kernel's write watch is unaffected (it notes the write all the same).
//! Writes by our own threads show as our module's sites.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const BLOCK: usize = 64 << 10;
const STRIDE: usize = 16;

/// The census's allocations: start, bytes, the title's protection.
static RANGES: Mutex<Vec<(usize, usize, u32)>> = Mutex::new(Vec::new());
/// Blocks armed now (read-only by us), by block number.
static ARMED: Mutex<Option<std::collections::HashSet<usize>>> = Mutex::new(None);
static FAULTS: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

/// Per (site, caller, caller's caller, allocation index): blocks written.
type Sites = HashMap<(usize, usize, usize, usize), u64>;
static SITES: Mutex<Option<Sites>> = Mutex::new(None);

pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CENSUS").is_some_and(|v| v == "1"))
}

/// The title committed `size` bytes of graphics memory at `at` with `protect`.
pub fn allocated(at: usize, size: usize, protect: u32) {
    if !on() || size < (1 << 20) {
        return;
    }
    RANGES.lock().unwrap_or_else(|e| e.into_inner()).push((at, size, protect));
    if !STARTED.swap(true, Ordering::Relaxed) {
        let _ = *START;
        install();
        std::thread::Builder::new().name("victory-census".into()).spawn(arm_loop).ok();
    }
}

fn install() {
    use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
    // SAFETY: the handler only touches our census state and protections.
    unsafe { AddVectoredExceptionHandler(1, Some(on_fault)) };
}

unsafe extern "system" fn on_fault(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, RtlCaptureStackBackTrace};
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    // SAFETY: the system passes the exception being dispatched.
    let r = unsafe { &*(*info).ExceptionRecord };
    if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS || r.NumberParameters < 2 || r.ExceptionInformation[0] != 1 {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let at = r.ExceptionInformation[1];
    let block = at / BLOCK;
    let ours = match ARMED.try_lock() {
        Ok(mut armed) => armed.as_mut().is_some_and(|a| a.remove(&block)),
        // The arming thread holds it: a block of ours may be armed right now.
        Err(_) => RANGES.try_lock().map(|r| r.iter().any(|&(s, n, _)| s <= at && at < s + n)).unwrap_or(false),
    };
    if !ours {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let mut old = 0;
    // SAFETY: a block of the title's memory we made read-only.
    unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) };
    FAULTS.fetch_add(1, Ordering::Relaxed);
    let mut frames = [std::ptr::null_mut(); 24];
    // SAFETY: fills at most `frames.len()` return addresses.
    let n = usize::from(unsafe { RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) });
    let site = r.ExceptionAddress as usize;
    let frames: Vec<usize> = frames[..n].iter().map(|&f| f as usize).collect();
    let (one, two) = match frames.iter().position(|&f| f == site) {
        Some(i) => (frames.get(i + 1).copied().unwrap_or(0), frames.get(i + 2).copied().unwrap_or(0)),
        None => (0, 0),
    };
    let range = RANGES.try_lock().ok().and_then(|r| r.iter().position(|&(s, n, _)| s <= at && at < s + n)).unwrap_or(usize::MAX);
    if let Ok(mut sites) = SITES.try_lock() {
        *sites.get_or_insert_with(HashMap::new).entry((site, one, two, range)).or_insert(0) += 1;
    }
    EXCEPTION_CONTINUE_EXECUTION
}

/// Kernel writes in progress (file reads into title memory): `[start, end)`.
static ACTIVE: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Kept for the length of a kernel write; drops its range.
pub struct KernelWrite(Option<(usize, usize)>);

impl Drop for KernelWrite {
    fn drop(&mut self) {
        if let Some(range) = self.0 {
            let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = active.iter().position(|&r| r == range) {
                active.swap_remove(i);
            }
        }
    }
}

/// The kernel is about to write `[at, at + len)` (it does not fault into the
/// handler, a read-only block would cut the read short): armed blocks there
/// are given back, and none is armed before the returned value is dropped.
pub fn kernel_writing(at: usize, len: usize) -> KernelWrite {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    if !on() || len == 0 || !STARTED.load(Ordering::Relaxed) {
        return KernelWrite(None);
    }
    let range = (at, at.saturating_add(len));
    let mut armed = ARMED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = armed.as_mut() {
        for block in range.0 / BLOCK..range.1.div_ceil(BLOCK) {
            if set.remove(&block) {
                let mut old = 0;
                // SAFETY: a block we made read-only.
                unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) };
            }
        }
    }
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).push(range);
    KernelWrite(Some(range))
}

fn arm_loop() {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
    let mut phase = 0usize;
    let mut last_log = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        // Not during loading: the census is of the running world.
        if START.elapsed().as_secs() < 90 {
            continue;
        }
        let ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut armed = ARMED.lock().unwrap_or_else(|e| e.into_inner());
        let set = armed.get_or_insert_with(Default::default);
        for &(start, size, _) in &ranges {
            let first = start.div_ceil(BLOCK);
            let end = (start + size) / BLOCK;
            let mut block = first + (STRIDE - first % STRIDE + phase) % STRIDE;
            let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone();
            while block < end {
                let (s, e) = (block * BLOCK, (block + 1) * BLOCK);
                if !set.contains(&block) && !active.iter().any(|&(a, b)| a < e && s < b) {
                    let mut old = 0;
                    // SAFETY: a block of the title's committed memory.
                    if unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READONLY, &mut old) } != 0 {
                        set.insert(block);
                    }
                }
                block += STRIDE;
            }
        }
        drop(armed);
        phase = (phase + 1) % STRIDE;
        if last_log.elapsed().as_secs() >= 10 {
            last_log = std::time::Instant::now();
            report(&ranges);
        }
    }
}

fn report(ranges: &[(usize, usize, u32)]) {
    let sites: Vec<_> = SITES.lock().unwrap_or_else(|e| e.into_inner()).take().into_iter().flatten().collect();
    let all: u64 = sites.iter().map(|s| s.1).sum();
    let mut sites = sites;
    sites.sort_by_key(|s| std::cmp::Reverse(s.1));
    tracing::info!(faults = FAULTS.load(Ordering::Relaxed), blocks = all, sites = sites.len(), "LOCAL census: blocks of graphics memory written in the last 10 s (one block in 16 looked at)");
    for ((site, one, two, range), n) in sites.into_iter().take(30) {
        let (alloc, protect) = ranges.get(range).map_or((0, 0), |&(s, _, p)| (s, p));
        tracing::info!(
            n,
            alloc = format_args!("{alloc:#x}"),
            protect = format_args!("{protect:#x}"),
            site = %victory_loader::locate(site),
            caller = %victory_loader::locate(one),
            caller2 = %victory_loader::locate(two),
            "LOCAL census site"
        );
    }
}
