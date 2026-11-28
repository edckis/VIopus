//! LOCAL TESTING ONLY (branch `re-pool`, never pushed): the slot allocator of
//! the title's big streaming pool (3,977 MB), hooked (`VICTORY_TILE_POOL`).
//!
//! The routine at image +0xf2c470 applies a batch of the title's mappings of
//! its streaming region (base at image +0x9e1dac0): for each run of pages to
//! map it takes slots one by one from the head of a free list, records each
//! (`record`, +0x55aa6a0: the page table entry of the region's page, bits
//! 20..41 the slot), then maps the batch with `XMemMapPhysicalPagesScatter`.
//! Unmapping gives each slot back at the free list's tail (`release`,
//! +0x221ba60, returns the slot). A slot is a page of the pool: its physical
//! page number is in a table of three 21-bit fields per u64 (pointer at
//! image +0x71bfcc0).
//!
//! The free list: links of three 21-bit fields per u64 (pointer at
//! +0x71bfcd0), head (u32 at +0x71bfcd8), tail (+0x71bfcdc), free slots
//! (+0x71bfce0); 0x1fffff ends it. First in, first out: over time a region's
//! pages come from all over the pool.
//!
//! What is hooked: the three calls of `record` in the take loops and the three
//! of `release` in the give-back loops (each loop reads the head again after
//! the call, and pushes at the tail right after it). Through jump stubs next
//! to the image, so the calls stay `call rel32`.
//!
//! `VICTORY_TILE_POOL=1`: the calls go through here and are counted, nothing
//! else changes. `=2`: before `record`, the slot after the one of the page
//! just below is moved to the head of the free list when it is free (else the
//! start of a run of free slots, else the head stays); the title's loop then
//! takes it, as if it had been there.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const RECORD: usize = 0x55aa6a0;
const RELEASE: usize = 0x221ba60;
const RECORD_SITES: [usize; 3] = [0xf2c68e, 0xf2c813, 0xf2c9d4];
const RELEASE_SITES: [usize; 3] = [0xf2c73f, 0xf2c8e6, 0xf2ca9b];
const PAGE_TABLE: usize = 0x71bfb08;
const PHYSICAL: usize = 0x71bfcc0;
const LINKS: usize = 0x71bfcd0;
const HEAD: usize = 0x71bfcd8;
const TAIL: usize = 0x71bfcdc;
const FREE: usize = 0x71bfce0;
const END: u32 = 0x1f_ffff;
const NONE: u32 = u32::MAX;
const SLOTS: usize = 1 << 21;

static BASE: AtomicUsize = AtomicUsize::new(0);
static MODE: AtomicUsize = AtomicUsize::new(0);
/// Since the start: slots taken after their neighbour's, at a free run's
/// start, from the head as the title would; given back.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn at<T>(rva: usize) -> *mut T {
    (BASE.load(Ordering::Relaxed) + rva) as *mut T
}

/// Field `i` of a table of three 21-bit fields per u64.
unsafe fn field(table: *const u64, i: u32) -> u32 {
    let (word, shift) = ((i / 3) as usize, (i % 3) * 21);
    // SAFETY: the title's table.
    ((unsafe { table.add(word).read() } >> shift) & u64::from(END)) as u32
}

unsafe fn set_field(table: *mut u64, i: u32, value: u32) {
    let (word, shift) = ((i / 3) as usize, (i % 3) * 21);
    // SAFETY: the title's table.
    unsafe {
        let w = table.add(word).read() & !(u64::from(END) << shift);
        table.add(word).write(w | (u64::from(value & END) << shift));
    }
}

/// The free list's previous links and which slots are free, made from the
/// title's list at the first call (its lock is held at every call).
struct Mirror {
    prev: Vec<u32>,
    free: Vec<bool>,
    cursor: usize,
}

static MIRROR: std::sync::Mutex<Option<Mirror>> = std::sync::Mutex::new(None);

unsafe fn links() -> *mut u64 {
    // SAFETY: the title's pointer.
    unsafe { at::<*mut u64>(LINKS).read() }
}

impl Mirror {
    unsafe fn build() -> Mirror {
        let mut m = Mirror { prev: vec![NONE; SLOTS], free: vec![false; SLOTS], cursor: 0 };
        // SAFETY: the title's list, under its lock.
        unsafe {
            let (links, free) = (links(), at::<u32>(FREE).read());
            let (mut slot, mut before) = (at::<u32>(HEAD).read(), NONE);
            let mut n = 0;
            while slot != END && n <= free {
                m.free[slot as usize] = true;
                m.prev[slot as usize] = before;
                before = slot;
                slot = field(links, slot);
                n += 1;
            }
            let physical = at::<*const u64>(PHYSICAL).read();
            let first: Vec<u32> = (0..6).map(|i| field(physical, i)).collect();
            tracing::info!(free, walked = n, ?first, "tile pool: the free list mirrored; the physical pages of the first slots (page numbers / 16)");
        }
        m
    }

    /// Moves free slot `s` to the head of the title's list.
    unsafe fn to_head(&mut self, s: u32) {
        // SAFETY: the title's list, under its lock.
        unsafe {
            let links = links();
            let head = at::<u32>(HEAD).read();
            if s == head {
                return;
            }
            let (before, after) = (self.prev[s as usize], field(links, s));
            set_field(links, before, after);
            if after != END {
                self.prev[after as usize] = before;
            }
            if at::<u32>(TAIL).read() == s {
                at::<u32>(TAIL).write(before);
            }
            set_field(links, s, head);
            if head != END {
                self.prev[head as usize] = s;
            }
            self.prev[s as usize] = NONE;
            at::<u32>(HEAD).write(s);
        }
    }

    /// A free slot starting a run of `run` free slots, looked for from the
    /// cursor on (a bounded look).
    fn run_start(&mut self, run: usize) -> Option<u32> {
        let n = self.free.len();
        let mut i = self.cursor;
        for _ in 0..(1 << 15) {
            if i + run <= n && self.free[i..i + run].iter().all(|&f| f) {
                self.cursor = (i + run) % n;
                return Some(i as u32);
            }
            i = (i + run) % n;
        }
        None
    }
}

/// In place of `record(page, slot)` at the take sites.
extern "system" fn record(page: u32, slot: u32) {
    let original: extern "system" fn(u32, u32) = unsafe { std::mem::transmute(BASE.load(Ordering::Relaxed) + RECORD) };
    let mut guard = MIRROR.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the title's state, under its lock (held by the caller).
    let m = guard.get_or_insert_with(|| unsafe { Mirror::build() });
    let mut chosen = slot;
    if MODE.load(Ordering::Relaxed) == 2 {
        // SAFETY: as above.
        unsafe {
            let below = page.checked_sub(1).map(|p| (at::<*const u64>(PAGE_TABLE).read().add(p as usize).read() >> 20) as u32 & END);
            let want = below.and_then(|b| b.checked_add(1)).filter(|&c| (c as usize) < SLOTS && m.free[c as usize]);
            let (pick, kind) = match want {
                Some(c) => (c, 0),
                None => match m.run_start(8) {
                    Some(c) => (c, 1),
                    None => (slot, 2),
                },
            };
            STATS[kind].fetch_add(1, Ordering::Relaxed);
            if pick != slot {
                m.to_head(pick);
            }
            chosen = pick;
        }
    } else {
        STATS[2].fetch_add(1, Ordering::Relaxed);
    }
    // The title's loop takes the head now: `chosen`.
    // SAFETY: the title's list, under its lock.
    unsafe {
        m.free[chosen as usize] = false;
        let after = field(links(), chosen);
        if after != END {
            m.prev[after as usize] = NONE;
        }
    }
    drop(guard);
    original(page, chosen);
}

/// In place of `release(page)` at the give-back sites: the slot goes to the tail.
extern "system" fn release(page: u32) -> u32 {
    let original: extern "system" fn(u32) -> u32 = unsafe { std::mem::transmute(BASE.load(Ordering::Relaxed) + RELEASE) };
    let slot = original(page);
    STATS[3].fetch_add(1, Ordering::Relaxed);
    if let Some(m) = MIRROR.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
        && (slot as usize) < SLOTS
    {
        // SAFETY: the title's tail, under its lock.
        let tail = unsafe { at::<u32>(TAIL).read() };
        m.free[slot as usize] = true;
        m.prev[slot as usize] = if tail == END { NONE } else { tail };
    }
    slot
}

/// `VICTORY_TILE_POOL`: 0 (unset) off, 1 counted only, 2 slots that follow one another.
pub fn asked() -> usize {
    std::env::var("VICTORY_TILE_POOL").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// Executable memory within 2 GB of the image, for the jump stubs.
#[cfg(windows)]
unsafe fn near(base: usize, size: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    let mut at = (base + size + 0xffff) & !0xffff;
    for _ in 0..4096 {
        // SAFETY: asks for fresh memory at a free address, or gets null.
        let got = unsafe { VirtualAlloc(at as *const _, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) } as usize;
        if got != 0 {
            return (got.abs_diff(base) < (1 << 31) - (1 << 26)).then_some(got);
        }
        at += 0x1_0000;
    }
    None
}

/// Hooks the six call sites in the image at `base` (of `size` bytes) in `mode`.
///
/// # Safety
/// The image stays mapped and nothing of it runs yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, mode: usize) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if size < FREE + 4 {
        return Err("the image is smaller than this build's");
    }
    // Every site must be `call rel32` to the function this build has there.
    let sites: Vec<(usize, usize, usize)> = RECORD_SITES
        .iter()
        .map(|&s| (s, RECORD, record as *const () as usize))
        .chain(RELEASE_SITES.iter().map(|&s| (s, RELEASE, release as *const () as usize)))
        .collect();
    for &(site, target, _) in &sites {
        // SAFETY: inside the image (checked above).
        let code = unsafe { std::slice::from_raw_parts((base + site) as *const u8, 5) };
        let rel = i32::from_le_bytes([code[1], code[2], code[3], code[4]]);
        if code[0] != 0xe8 || (site as i64 + 5 + i64::from(rel)) as usize != target {
            return Err("a call site's bytes are not the ones expected (another build?)");
        }
    }
    // SAFETY: as documented; nothing runs yet.
    unsafe {
        let stubs = near(base, size).ok_or("no memory for jump stubs within 2 GB of the image")?;
        BASE.store(base, Ordering::Relaxed);
        MODE.store(mode, Ordering::Relaxed);
        for (i, &(site, _, hook)) in sites.iter().enumerate() {
            let stub = stubs + i * 16;
            let mut code = vec![0x48, 0xb8];
            code.extend_from_slice(&(hook as u64).to_le_bytes());
            code.extend_from_slice(&[0xff, 0xe0]);
            std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len());
            let at = base + site;
            let rel = (stub as i64 - (at as i64 + 5)) as i32;
            let mut old = 0;
            if VirtualProtect(at as *const _, 5, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make a call site writable");
            }
            std::ptr::copy_nonoverlapping(rel.to_le_bytes().as_ptr(), (at + 1) as *mut u8, 4);
            VirtualProtect(at as *const _, 5, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, 5);
        }
        FlushInstructionCache(GetCurrentProcess(), stubs as *const _, 4096);
    }
    Ok(())
}

/// Since the start: (after the neighbour's, at a free run's start, the head, given back).
pub fn stats() -> [u64; 4] {
    STATS.each_ref().map(|s| s.load(Ordering::Relaxed))
}

/// Free slots and the longest run of free slots now (0, 0 before the mirror).
pub fn pool() -> (u64, u64) {
    MIRROR.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or((0, 0), |m| {
        let (mut free, mut best, mut run) = (0u64, 0u64, 0u64);
        for &f in &m.free {
            free += u64::from(f);
            run = if f { run + 1 } else { 0 };
            best = best.max(run);
        }
        (free, best)
    })
}
