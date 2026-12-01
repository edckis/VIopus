//! LOCAL (re-pool) diagnostics for the native-memory port
//! (`VICTORY_LAND_TOUCH=1`): of what the card wrote and the relay landed in
//! title memory (~29 MB a frame, the biggest memory step left on the
//! critical path), how much does the title's CPU ever touch before the card
//! writes it again?
//!
//! After a landing's merge, the whole 4 KiB pages inside its pieces are made
//! no-access; before the next merge the pages it lands in are opened again
//! (so the layer's own landing never faults). A first-in-line exception
//! handler opens a touched page and counts the touch by the instruction that
//! made it (read or write). The ratio "pages touched / pages protected" is
//! what landing on demand would save.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const PAGE: usize = 4096;

/// `VICTORY_LAND_TOUCH=1`.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_LAND_TOUCH").is_some_and(|v| v == "1");
        if on {
            install();
        }
        on
    })
}

/// Pages made no-access and not opened since.
static SHUT: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());
/// Every page ever shut (the handler opens a fault's page only if it is one).
static EVER: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());
/// Touches by instruction address: [reads, writes].
static BY: Mutex<Option<HashMap<(usize, usize), [u64; 2]>>> = Mutex::new(None);
/// Pages shut, opened by a landing, touched (read, write), touch faults on pages not ours.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

fn protect(from: usize, to: usize, prot: u32) -> bool {
    let mut old = 0;
    // SAFETY: title memory the relay just landed in; only its protection changes.
    unsafe { windows_sys::Win32::System::Memory::VirtualProtect(from as *const _, to - from, prot, &mut old) != 0 }
}

/// Before a merge into `pieces` (title address, bytes): their shut pages open.
pub(crate) fn before(pieces: &[(usize, usize)]) {
    if !on() {
        return;
    }
    let mut shut = SHUT.lock().unwrap_or_else(|e| e.into_inner());
    for &(at, len) in pieces {
        let (from, to) = (at & !(PAGE - 1), (at + len + PAGE - 1) & !(PAGE - 1));
        let pages: Vec<usize> = shut.range(from..to).copied().collect();
        if pages.is_empty() {
            continue;
        }
        for run in pages.chunk_by(|a, b| b - a == PAGE) {
            protect(run[0], run[run.len() - 1] + PAGE, windows_sys::Win32::System::Memory::PAGE_READWRITE);
        }
        for p in &pages {
            shut.remove(p);
        }
        COUNTS[1].fetch_add(pages.len() as u64, Relaxed);
    }
}

/// After a merge into `pieces`: their whole pages shut.
pub(crate) fn after(pieces: &[(usize, usize)]) {
    if !on() {
        return;
    }
    let mut shut = SHUT.lock().unwrap_or_else(|e| e.into_inner());
    let mut ever = EVER.lock().unwrap_or_else(|e| e.into_inner());
    for &(at, len) in pieces {
        let (from, to) = ((at + PAGE - 1) & !(PAGE - 1), (at + len) & !(PAGE - 1));
        if from >= to {
            continue;
        }
        if protect(from, to, windows_sys::Win32::System::Memory::PAGE_NOACCESS) {
            for p in (from..to).step_by(PAGE) {
                shut.insert(p);
                ever.insert(p);
            }
            COUNTS[0].fetch_add(((to - from) / PAGE) as u64, Relaxed);
        }
    }
}

unsafe extern "system" fn on_fault(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    const CONTINUE_EXECUTION: i32 = -1;
    const CONTINUE_SEARCH: i32 = 0;
    // SAFETY: the exception's own records.
    let (code, rip, write, at, rsp) = unsafe {
        let r = &*(*info).ExceptionRecord;
        if r.NumberParameters < 2 {
            return CONTINUE_SEARCH;
        }
        let c = &*(*info).ContextRecord;
        (r.ExceptionCode as u32, c.Rip as usize, r.ExceptionInformation[0] == 1, r.ExceptionInformation[1], c.Rsp as usize)
    };
    if code != 0xc000_0005 {
        return CONTINUE_SEARCH;
    }
    let page = at & !(PAGE - 1);
    // (try_lock: a fault while this thread holds a lock is not one of ours.)
    let Ok(ever) = EVER.try_lock() else { return CONTINUE_SEARCH };
    if !ever.contains(&page) {
        return CONTINUE_SEARCH;
    }
    drop(ever);
    let was_shut = SHUT.try_lock().map(|mut s| s.remove(&page)).unwrap_or(false);
    if !protect(page, page + PAGE, windows_sys::Win32::System::Memory::PAGE_READWRITE) {
        return CONTINUE_SEARCH;
    }
    if was_shut {
        COUNTS[if write { 3 } else { 2 }].fetch_add(1, Relaxed);
        if let Ok(mut by) = BY.try_lock() {
            // (The word at the stack top: the caller, when a leaf like the safe copy faulted.)
            // SAFETY: the faulting thread's own stack.
            let top = unsafe { std::ptr::read_volatile(rsp as *const usize) };
            by.get_or_insert_with(HashMap::new).entry((rip, top)).or_insert([0; 2])[usize::from(write)] += 1;
        }
    } else {
        COUNTS[4].fetch_add(1, Relaxed);
    }
    CONTINUE_EXECUTION
}

fn install() {
    // SAFETY: a handler that only reads the exception and our own state.
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(on_fault)) };
}

/// The log line (`crate::copystat::log`).
pub(crate) fn log() {
    if !on() {
        return;
    }
    let c = COUNTS.each_ref().map(|c| c.load(Relaxed));
    let mut top: Vec<((usize, usize), [u64; 2])> = BY.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|m| m.iter().map(|(k, v)| (*k, *v)).collect()).unwrap_or_default();
    top.sort_by_key(|(_, v)| std::cmp::Reverse(v[0] + v[1]));
    let top: Vec<String> = top.iter().take(16).map(|(rip, v)| format!("{:#x} (top {:#x}) r{} w{}", rip.0, rip.1, v[0], v[1])).collect();
    // SAFETY: the process's own module.
    let exe = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) } as usize;
    tracing::info!(
        exe = format_args!("{exe:#x}"),
        "land touch (VICTORY_LAND_TOUCH): since the start {} landed pages shut, {} opened again by a landing, {} touched by the CPU first ({} reads, {} writes), {} faults again; by instruction: {}",
        c[0],
        c[1],
        c[2] + c[3],
        c[2],
        c[3],
        c[4],
        top.join(", ")
    );
}
