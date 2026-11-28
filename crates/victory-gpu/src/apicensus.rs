//! LOCAL TESTING ONLY (branch re-pool): who in the title calls each command
//! list method (port plan, step 0.4).
//!
//! With `VICTORY_API_CENSUS=<file>`, recording lists get a table of small
//! stubs instead of the methods themselves. Each stub notes its return
//! address and slot in a ring, then jumps to the method, so nothing else
//! changes. A thread empties the ring into counts and writes them to the
//! file every 20 s: `allocation base, offset, slot, calls`, offsets
//! relative to the allocation holding the caller (the title's image).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const ENTRIES: usize = 1 << 16;
const STUB: usize = 64;

struct Ring {
    base: *mut u8,
}
// SAFETY: written by stubs with atomics for the index; read racily on purpose.
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

static RING: OnceLock<Option<Ring>> = OnceLock::new();
static TABLES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

fn file() -> Option<std::path::PathBuf> {
    static FILE: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    FILE.get_or_init(|| std::env::var_os("VICTORY_API_CENSUS").filter(|v| !v.is_empty() && v != "0").map(Into::into))
        .clone()
}

pub(crate) fn on() -> bool {
    file().is_some()
}

fn ring() -> Option<&'static Ring> {
    RING.get_or_init(|| {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        // SAFETY: a fresh allocation.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 64 + ENTRIES * 16, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) }.cast::<u8>();
        if base.is_null() {
            return None;
        }
        let ring = Ring { base };
        let at = base as usize;
        let _ = std::thread::Builder::new().name("victory-api-census".into()).spawn(move || collect(at));
        Some(ring)
    })
    .as_ref()
}

/// The stub table standing in for `real` (160 slots), made once per table.
pub(crate) fn table(real: *const *const ()) -> Option<*const *const ()> {
    let ring = ring()?;
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, t)) = tables.iter().find(|(r, _)| *r == real as usize) {
        return Some(t as *const *const ());
    }
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect,
    };
    const SLOTS: usize = 160;
    let size = SLOTS * STUB + SLOTS * 8;
    // SAFETY: a fresh allocation.
    let code = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) }.cast::<u8>();
    if code.is_null() {
        return None;
    }
    let b = ring.base as u64;
    let mask = (ENTRIES - 1) as u32;
    let table = unsafe { code.add(SLOTS * STUB) }.cast::<*const ()>();
    for s in 0..SLOTS {
        // SAFETY: `real` has SLOTS entries.
        let r = unsafe { *real.add(s) } as u64;
        let mut c: Vec<u8> = Vec::with_capacity(STUB);
        c.extend([0x49, 0xBA]); // mov r10, ring
        c.extend(b.to_le_bytes());
        c.extend([0x41, 0xBB, 1, 0, 0, 0]); // mov r11d, 1
        c.extend([0xF0, 0x4D, 0x0F, 0xC1, 0x1A]); // lock xadd [r10], r11
        c.extend([0x41, 0x81, 0xE3]); // and r11d, mask
        c.extend(mask.to_le_bytes());
        c.extend([0x49, 0xC1, 0xE3, 0x04]); // shl r11, 4
        c.extend([0x48, 0x8B, 0x04, 0x24]); // mov rax, [rsp]
        c.extend([0x4B, 0x89, 0x44, 0x1A, 0x40]); // mov [r10+r11+0x40], rax
        c.extend([0x4B, 0xC7, 0x44, 0x1A, 0x48]); // mov qword [r10+r11+0x48], slot
        c.extend((s as u32).to_le_bytes());
        c.extend([0x48, 0xB8]); // mov rax, method
        c.extend(r.to_le_bytes());
        c.extend([0xFF, 0xE0]); // jmp rax
        assert!(c.len() <= STUB);
        // SAFETY: inside the allocation.
        unsafe {
            std::ptr::copy_nonoverlapping(c.as_ptr(), code.add(s * STUB), c.len());
            table.add(s).write(if r == 0 { std::ptr::null() } else { code.add(s * STUB).cast() });
        }
    }
    let mut old = 0;
    // SAFETY: our allocation.
    unsafe { VirtualProtect(code.cast(), size, PAGE_EXECUTE_READ, &mut old) };
    tables.push((real as usize, table as usize));
    tracing::warn!("API census: list methods go through stubs (VICTORY_API_CENSUS)");
    Some(table.cast_const())
}

fn collect(base: usize) {
    let counter = unsafe { &*(base as *const AtomicU64) };
    let mut seen = 0u64;
    let mut counts: HashMap<(u64, u32), u64> = HashMap::new();
    let mut lost = 0u64;
    let mut last = std::time::Instant::now();
    let file = file();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(4));
        let now = counter.load(Ordering::Relaxed);
        if now - seen > ENTRIES as u64 - 1024 {
            lost += now - seen - (ENTRIES as u64 - 1024);
            seen = now - (ENTRIES as u64 - 1024);
        }
        while seen < now {
            let e = base + 64 + ((seen as usize) & (ENTRIES - 1)) * 16;
            // SAFETY: inside the ring; racy reads are fine for a census.
            let (ret, slot) = unsafe { ((e as *const u64).read_volatile(), ((e + 8) as *const u64).read_volatile()) };
            *counts.entry((ret, slot as u32)).or_default() += 1;
            seen += 1;
        }
        if last.elapsed().as_secs() >= 20
            && let Some(path) = &file
        {
            last = std::time::Instant::now();
            write(path, &counts, now, lost);
        }
    }
}

fn write(path: &std::path::Path, counts: &HashMap<(u64, u32), u64>, total: u64, lost: u64) {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut bases: HashMap<u64, u64> = HashMap::new();
    let mut rows: Vec<(u64, u64, u32, u64)> = Vec::with_capacity(counts.len());
    for (&(ret, slot), &n) in counts {
        let page = ret & !0xfff;
        let alloc = *bases.entry(page).or_insert_with(|| {
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a query only.
            let ok = unsafe { VirtualQuery(ret as *const _, &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } != 0;
            if ok { info.AllocationBase as u64 } else { 0 }
        });
        rows.push((alloc, ret - alloc, slot, n));
    }
    rows.sort_by(|a, b| b.3.cmp(&a.3));
    let mut out = format!("# calls {total}, lost {lost}, distinct {}\n", rows.len());
    for (alloc, off, slot, n) in rows {
        out.push_str(&format!("{alloc:#x} {off:#x} {:#x} {n}\n", slot * 8));
    }
    let _ = std::fs::write(path, out);
}
