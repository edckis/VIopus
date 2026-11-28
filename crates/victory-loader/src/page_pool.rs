//! LOCAL TESTING ONLY (branch `re-pool`, never pushed): the title's physical
//! page manager, rebuilt from its code and hooked (`VICTORY_PAGE_POOL`).
//!
//! The title keeps one pool of 64 KiB physical pages (one `XMemAllocatePhysicalPages`
//! of the 3,977 MB section, made by the routine at image +0x22163d0) and maps
//! them one page at a time into its sparse regions (+0x4c030 commits a range
//! page by page). Its state, at image +0x71b63b8:
//!
//! | offset | what |
//! |---|---|
//! | +0x00 | the lock (taken by +0x4b40, let go by +0x4d9dab0) |
//! | +0x20 | free pages (u64) |
//! | +0x28 | all pages (u64) |
//! | +0x30 | the physical page numbers, by page index (u64 array) |
//! | +0x38, +0x40 | the mapped addresses, sorted, each `address \| page index` (u64 array: begin, end) |
//! | +0x48 | the free list's links, by page index (u16 array) |
//! | +0x50 | the free list's head (u16) |
//! | +0x58 | the most pages in use at once (u64) |
//!
//! Only +0x22163d0 (makes it), `map_pages` (+0x2216940) and `unmap_page`
//! (+0x2216a60) touch the free list; others only take the lock.
//!
//! - `map_pages(address)`: takes the free list's head, puts `address | index`
//!   into the sorted table, maps that one page there, returns whether a page
//!   was free.
//! - `unmap_page(address)`: finds the address in the table, puts its page back
//!   at the free list's head, takes the entry out, queues the unmapping (+0x2216b20).
//!
//! The free list is last in, first out: after some streaming the pages a
//! region gets lie all over the pool, so the title's buffers are scattered
//! pages of the section (the layer cannot read them in place, port 1).
//!
//! `VICTORY_PAGE_POOL=1`: both functions replaced by this file's rebuild of
//! them, which does what the title's code does (proof that the rebuild is
//! the same). `=2`: the same, but `map_pages` takes the page after the one
//! shown just below the address when that page is free, else the first page
//! of a run of free pages, else the head: a region's pages follow one another
//! in the section.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const MAP_PAGES: usize = 0x2216940;
const UNMAP_PAGE: usize = 0x2216a60;
const STATE: usize = 0x71b63b8;
const LOCK: usize = 0x4b40;
const UNLOCK: usize = 0x4d9dab0;
const QUEUE_UNMAP: usize = 0x2216b20;
const XMEM_MAP: usize = 0x5f3fce0;

/// The first bytes of each function, as this build of the title has them.
const MAP_PAGES_BYTES: [u8; 16] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x0d, 0x65];
const UNMAP_PAGE_BYTES: [u8; 16] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x0d, 0x48, 0xf9, 0xf9, 0x04];

const PAGE: u64 = 1 << 16;
const NONE: u16 = u16::MAX;

static BASE: AtomicUsize = AtomicUsize::new(0);
static MODE: AtomicUsize = AtomicUsize::new(0);
/// Since the start: pages taken after their neighbour's, at the start of a
/// free run, from the head; pages given back; maps that found no page.
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

#[repr(C)]
struct State {
    lock: [u8; 0x20],
    free: u64,
    total: u64,
    pages: *const u64,
    table: *mut u64,
    table_end: *mut u64,
    next: *mut u16,
    head: u16,
    _pad: [u8; 6],
    peak: u64,
}

fn state() -> *mut State {
    (BASE.load(Ordering::Relaxed) + STATE) as *mut State
}

unsafe fn call<T>(rva: usize) -> T {
    // SAFETY: the caller names a function of the title with that signature.
    unsafe { std::mem::transmute_copy(&(BASE.load(Ordering::Relaxed) + rva)) }
}

/// The first entry of the sorted table not below `address` (the title's
/// branchless lower bound).
unsafe fn lower_bound(s: &State, address: u64) -> *mut u64 {
    let mut first = s.table;
    // SAFETY: begin and end of the title's table.
    let mut len = unsafe { s.table_end.offset_from(s.table) };
    while len > 0 {
        let half = len >> 1;
        // SAFETY: inside the table.
        let mid = unsafe { first.offset(half) };
        if unsafe { mid.read() } < address {
            first = unsafe { mid.add(1) };
            len -= half + 1;
        } else {
            len = half;
        }
    }
    first
}

/// The doubly linked mirror of the free list (mode 2): which pages are free and
/// each one's previous link, made from the title's list at the first call.
struct Mirror {
    prev: Vec<u16>,
    free: Vec<bool>,
    cursor: usize,
}

static MIRROR: std::sync::Mutex<Option<Mirror>> = std::sync::Mutex::new(None);

impl Mirror {
    unsafe fn build(s: &State) -> Mirror {
        let n = s.total as usize;
        let mut m = Mirror { prev: vec![NONE; n], free: vec![false; n], cursor: 0 };
        let mut at = s.head;
        let mut before = NONE;
        for _ in 0..s.free {
            if at as usize >= n {
                break;
            }
            m.free[at as usize] = true;
            m.prev[at as usize] = before;
            before = at;
            // SAFETY: a link of the title's list.
            at = unsafe { s.next.add(at as usize).read() };
        }
        m
    }

    /// Takes page `i` out of the title's free list (it is free).
    unsafe fn unlink(&mut self, s: &mut State, i: u16) {
        // SAFETY: links of the title's list.
        let after = unsafe { s.next.add(i as usize).read() };
        let before = self.prev[i as usize];
        if before == NONE {
            s.head = after;
        } else {
            unsafe { s.next.add(before as usize).write(after) };
        }
        if (after as usize) < self.prev.len() {
            self.prev[after as usize] = before;
        }
        self.free[i as usize] = false;
        self.prev[i as usize] = NONE;
    }

    /// Page `i` was put at the head of the title's list.
    fn pushed(&mut self, s: &State, i: u16) {
        // SAFETY: the link the title's code just wrote.
        let after = unsafe { s.next.add(i as usize).read() };
        if (after as usize) < self.prev.len() {
            self.prev[after as usize] = i;
        }
        self.prev[i as usize] = NONE;
        self.free[i as usize] = true;
    }

    /// A free page at the start of a free run of at least `run` pages, looked for
    /// from the cursor on (a bounded look).
    fn run_start(&mut self, run: usize) -> Option<u16> {
        let n = self.free.len();
        let mut i = self.cursor;
        for _ in 0..n.min(1 << 14) {
            if i + run <= n && self.free[i..i + run].iter().all(|&f| f) {
                self.cursor = (i + run) % n;
                return Some(i as u16);
            }
            i = (i + 1) % n;
        }
        None
    }
}

/// The rebuilt `map_pages` (image +0x2216940).
extern "system" fn map_pages(address: u64) -> u32 {
    // SAFETY: the title's state and functions, under its lock as its own code.
    unsafe {
        let s = &mut *state();
        let lock: extern "system" fn(*mut u8) = call(LOCK);
        let unlock: extern "system" fn(*mut u8) = call(UNLOCK);
        lock(s.lock.as_mut_ptr());
        let n = s.free;
        if n != 0 {
            s.free = n - 1;
            let used = s.total - (n - 1);
            if used > s.peak {
                s.peak = used;
            }
            let at = lower_bound(s, address);
            let tail = s.table_end.offset_from(at) as usize;
            std::ptr::copy(at, at.add(1), tail);
            s.table_end = s.table_end.add(1);
            let index = if MODE.load(Ordering::Relaxed) == 2 { choose(s, address) } else { s.head };
            at.write(u64::from(index) | address);
            let page = s.pages.add(index as usize).read();
            let xmem_map: extern "system" fn(u64, u64, *const u64) -> i32 = call(XMEM_MAP);
            if xmem_map(address, 1, &page) == 0 {
                std::arch::asm!("int3");
            }
            if MODE.load(Ordering::Relaxed) != 2 {
                s.head = s.next.add(s.head as usize).read();
            }
        } else {
            STATS[4].fetch_add(1, Ordering::Relaxed);
        }
        unlock(s.lock.as_mut_ptr());
        u32::from(n != 0)
    }
}

/// Mode 2's choice, taken out of the free list here (the lock is held).
unsafe fn choose(s: &mut State, address: u64) -> u16 {
    let mut mirror = MIRROR.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the title's state, under its lock.
    let m = mirror.get_or_insert_with(|| unsafe { Mirror::build(s) });
    let total = m.free.len();
    // The page shown just below: its index is in the table.
    let below = address.wrapping_sub(PAGE);
    let at = unsafe { lower_bound(s, below) };
    let neighbour = (at < s.table_end).then(|| unsafe { at.read() }).filter(|e| e & !0xffff == below).map(|e| (e & 0xffff) as usize + 1);
    let (index, kind) = match neighbour.filter(|&i| i < total && m.free[i]) {
        Some(i) => (i as u16, 0),
        None => match m.run_start(4) {
            Some(i) => (i, 1),
            None => (s.head, 2),
        },
    };
    STATS[kind].fetch_add(1, Ordering::Relaxed);
    unsafe { m.unlink(s, index) };
    index
}

/// The rebuilt `unmap_page` (image +0x2216a60).
extern "system" fn unmap_page(address: u64) {
    // SAFETY: as `map_pages`.
    unsafe {
        let s = &mut *state();
        let lock: extern "system" fn(*mut u8) = call(LOCK);
        let unlock: extern "system" fn(*mut u8) = call(UNLOCK);
        lock(s.lock.as_mut_ptr());
        s.free += 1;
        let at = lower_bound(s, address);
        let index = (at.read() & 0xffff) as u16;
        s.next.add(index as usize).write(s.head);
        s.head = index;
        if MODE.load(Ordering::Relaxed) == 2
            && let Some(m) = MIRROR.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
        {
            m.pushed(s, index);
        }
        let tail = s.table_end.offset_from(at.add(1)) as usize;
        std::ptr::copy(at.add(1), at, tail);
        s.table_end = s.table_end.sub(1);
        STATS[3].fetch_add(1, Ordering::Relaxed);
        let queue: extern "system" fn(u64) = call(QUEUE_UNMAP);
        queue(address);
        unlock(s.lock.as_mut_ptr());
    }
}

/// `VICTORY_PAGE_POOL`: 0 (unset) off, 1 the rebuild as the title has it, 2 pages
/// that follow one another.
pub fn asked() -> usize {
    std::env::var("VICTORY_PAGE_POOL").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// Puts `mov rax, target; jmp rax` over the start of the function at `at`
/// if its first bytes are `was`.
#[cfg(windows)]
unsafe fn hook(at: usize, was: &[u8; 16], target: usize) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: inside the mapped image (the caller checked).
    let there = unsafe { std::slice::from_raw_parts(at as *const u8, 16) };
    if there != was {
        return Err("the title's bytes there are not the ones expected (another build?)");
    }
    let mut code = vec![0x48, 0xb8];
    code.extend_from_slice(&(target as u64).to_le_bytes());
    code.extend_from_slice(&[0xff, 0xe0]);
    let mut old = 0;
    // SAFETY: the function's first bytes, made writable for this; nothing runs them yet.
    unsafe {
        if VirtualProtect(at as *const _, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make it writable");
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        VirtualProtect(at as *const _, code.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, code.len());
    }
    Ok(())
}

/// Hooks both functions in the image at `base` (of `size` bytes) in `mode`.
///
/// # Safety
/// The image stays mapped and nothing of it runs yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, mode: usize) -> Result<(), &'static str> {
    if size < STATE + std::mem::size_of::<State>() {
        return Err("the image is smaller than this build's");
    }
    BASE.store(base, Ordering::Relaxed);
    MODE.store(mode, Ordering::Relaxed);
    // SAFETY: inside the image (checked above); nothing runs yet.
    unsafe {
        hook(base + MAP_PAGES, &MAP_PAGES_BYTES, map_pages as *const () as usize)?;
        hook(base + UNMAP_PAGE, &UNMAP_PAGE_BYTES, unmap_page as *const () as usize)?;
    }
    Ok(())
}

/// The pool now: all pages, free pages, the longest run of free pages (mode 2's
/// mirror; 0 before it is made).
pub fn pool() -> (u64, u64, u64) {
    if BASE.load(Ordering::Relaxed) == 0 {
        return (0, 0, 0);
    }
    // SAFETY: plain reads of the title's counters (a torn value is only a log line).
    let (total, free) = unsafe { ((*state()).total, (*state()).free) };
    let longest = MIRROR.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |m| {
        let (mut best, mut run) = (0u64, 0u64);
        for &f in &m.free {
            run = if f { run + 1 } else { 0 };
            best = best.max(run);
        }
        best
    });
    (total, free, longest)
}

/// Since the start: (after the neighbour, at a free run's start, the head,
/// given back, none free).
pub fn stats() -> [u64; 5] {
    STATS.each_ref().map(|s| s.load(Ordering::Relaxed))
}
