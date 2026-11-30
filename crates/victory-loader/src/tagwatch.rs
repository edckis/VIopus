//! LOCAL TESTING ONLY (branch re-pool, never push): who writes the title's
//! command-memory tags (`VICTORY_TAG_WATCH=1`, with `VICTORY_FRAMES_AHEAD`).
//!
//! The block allocators +0x4e9b480 and +0x50b8970 write a tag {next = 0,
//! sync object, value} into the last 24 bytes of a block they give out
//! (+0x4e9b4e2 / +0x50b89cf: `mov qword [r14], 0; mov [r14+8], rbx`). With
//! three frames in flight such tags were found corrupted (2026-11-30), and no
//! landing of ours touched them. Here both stores call a stub that also puts
//! the tag's address in a ring; a thread of ours checks the tags it knows
//! every few milliseconds, logs one that changed into what no tag holds, and
//! sets the processor's data breakpoints (DR0/DR1) on it, DR2/DR3 on the two
//! newest tags, on every thread; a vectored handler logs each write it
//! catches: where it was (title offset), the thread, the stack.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const SITES: [usize; 2] = [0x4e9b4e2, 0x50b89cf];
const WAS: [u8; 11] = [0x49, 0xc7, 0x06, 0x00, 0x00, 0x00, 0x00, 0x49, 0x89, 0x5e, 0x08];
const RING: usize = 4096;

static BASE: AtomicUsize = AtomicUsize::new(0);
static STUB: AtomicUsize = AtomicUsize::new(0);
/// Hits caught by the handler: [rip, thread, dr6, address hit, value, 32 stack words].
static HITS: [[AtomicU64; 37]; 256] = [const { [const { AtomicU64::new(0) }; 37] }; 256];
static HIT_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Threads the last arming went over.
static ARMED_THREADS: AtomicUsize = AtomicUsize::new(0);
static WATCHED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// `VICTORY_TAG_WATCH=1`.
pub fn asked() -> bool {
    std::env::var("VICTORY_TAG_WATCH").is_ok_and(|v| v.trim() == "1")
}

#[cfg(windows)]
unsafe extern "system" fn on_exception(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid pointers.
    unsafe {
        let record = &*(*info).ExceptionRecord;
        let context = &mut *(*info).ContextRecord;
        if record.ExceptionCode != 0x8000_0004u32 as i32 || context.Dr6 & 0xf == 0 {
            return 0; // EXCEPTION_CONTINUE_SEARCH
        }
        let n = HIT_COUNT.fetch_add(1, Ordering::Relaxed);
        if n < HITS.len() {
            let h = &HITS[n];
            let which = (context.Dr6 & 0xf).trailing_zeros() as usize;
            let at = WATCHED[which].load(Ordering::Relaxed);
            h[0].store(context.Rip, Ordering::Relaxed);
            h[1].store(u64::from(windows_sys::Win32::System::Threading::GetCurrentThreadId()), Ordering::Relaxed);
            h[2].store(context.Dr6, Ordering::Relaxed);
            h[3].store(at, Ordering::Relaxed);
            h[4].store(if at != 0 { std::ptr::read_volatile(at as *const u64) } else { 0 }, Ordering::Relaxed);
            for i in 0..32 {
                h[5 + i].store(std::ptr::read_volatile((context.Rsp as *const u64).add(i)), Ordering::Relaxed);
            }
        }
        context.Dr6 = 0;
        -1 // EXCEPTION_CONTINUE_EXECUTION
    }
}

/// Sets DR0..DR3 (8-byte write watches; 0: off) on every thread of the
/// process but the caller's.
#[cfg(windows)]
fn arm(addresses: [u64; 4]) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, GetThreadContext, SetThreadContext};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_SET_CONTEXT,
        THREAD_SUSPEND_RESUME,
    };
    for (w, a) in WATCHED.iter().zip(addresses) {
        w.store(a, Ordering::Relaxed);
    }
    let mut dr7 = 0u64;
    for (n, a) in addresses.iter().enumerate() {
        if *a != 0 {
            dr7 |= 1 << (2 * n) | 1 << (16 + 4 * n) | 2 << (18 + 4 * n);
        }
    }
    // SAFETY: plain Win32 calls; nothing is allocated while a thread is suspended.
    unsafe {
        let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return;
        }
        let mut ids = Vec::with_capacity(4096);
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut e) != 0;
        while ok {
            if e.th32OwnerProcessID == pid && e.th32ThreadID != me && ids.len() < ids.capacity() {
                ids.push(e.th32ThreadID);
            }
            ok = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        ARMED_THREADS.store(ids.len(), Ordering::Relaxed);
        for id in ids {
            let t = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT, 0, id);
            if t.is_null() {
                continue;
            }
            if SuspendThread(t) != u32::MAX {
                let mut c: CONTEXT = std::mem::zeroed();
                c.ContextFlags = 0x0010_0010; // CONTEXT_DEBUG_REGISTERS
                if GetThreadContext(t, &mut c) != 0 {
                    c.Dr0 = addresses[0];
                    c.Dr1 = addresses[1];
                    c.Dr2 = addresses[2];
                    c.Dr3 = addresses[3];
                    c.Dr7 = dr7;
                    SetThreadContext(t, &c);
                }
                ResumeThread(t);
            }
            CloseHandle(t);
        }
    }
}

/// Reads 16 bytes of memory that may be gone, without faulting.
#[cfg(windows)]
fn read16(at: u64) -> Option<[u64; 2]> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut out = [0u64; 2];
    let mut got = 0usize;
    // SAFETY: reads into our own buffer.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), 16, &mut got) };
    (ok != 0 && got == 16).then_some(out)
}

/// What no tag holds: a next that is not 0 and not an aligned pointer, or a
/// sync object pointer that is not aligned or not in the heap's range.
fn odd(next: u64, sync: u64) -> bool {
    let bad_ptr = |p: u64| p & 7 != 0 || p < 0x1_0000 || p >> 47 != 0;
    (next != 0 && bad_ptr(next)) || bad_ptr(sync)
}

#[cfg(windows)]
fn watch(base: usize) {
    let stub = STUB.load(Ordering::Relaxed);
    let idx = (stub + 0x800) as *const AtomicU64;
    let ring = (stub + 0x1000) as *const u64;
    let mut seen = 0u64;
    let mut known: std::collections::HashMap<u64, (u64, u64, std::time::Instant)> = std::collections::HashMap::new();
    let mut fixed: [u64; 2] = [0, 0];
    let mut newest: [u64; 2] = [0, 0];
    let mut last_arm = std::time::Instant::now();
    let mut rotate = 0usize;
    let mut hits_logged = 0;
    let mut odd_logged = 0;
    let mut pool_logged = 0;
    let mut counts = [0u64; 3];
    let mut records: std::collections::HashMap<u64, (u64, std::time::Instant, u64)> = std::collections::HashMap::new();
    let mut owners: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
    let mut live: std::collections::BTreeMap<u64, u64> = std::collections::BTreeMap::new();
    let mut size_logged = 0u64;
    let started = std::time::Instant::now();
    let rel = |p: u64| if p as usize >= base && (p as usize) < base + 0x1000_0000 { format!("title+{:#x}", p as usize - base) } else { format!("{p:#x}") };
    eprintln!("tag watch: on (stub {stub:#x})");
    loop {
        std::thread::sleep(std::time::Duration::from_millis(3));
        // SAFETY: the stub's data page, ours.
        let now = unsafe { (*idx).load(Ordering::Acquire) } & 0xffff_ffff;
        if now - seen > RING as u64 {
            seen = now - RING as u64;
        }
        while seen < now {
            // SAFETY: inside the ring.
            let entry = unsafe { std::ptr::read_volatile(ring.add(seen as usize % RING)) };
            seen += 1;
            let (at, kind) = (entry & !7, entry & 7);
            match kind {
                0 => {
                    if let Some([n, s]) = read16(at) {
                        known.insert(at, (n, s, std::time::Instant::now()));
                        newest = [at, newest[0]];
                    }
                }
                1 | 2 => {
                    // A pool record handed out (1, +0x5c280) or released (2, +0x24749d0).
                    let memory = read16(at + 0x10).map_or(0, |m| m[0]);
                    let was = records.insert(at, (kind, std::time::Instant::now(), memory));
                    if let Some((before, t, _)) = was {
                        if before == kind && pool_logged < 60 {
                            pool_logged += 1;
                            eprintln!(
                                "tag watch: pool record {at:#x} (memory {memory:#x}) {} twice, {:.0} ms apart ({:.1} s in)",
                                if kind == 1 { "HANDED OUT" } else { "RELEASED" },
                                t.elapsed().as_secs_f64() * 1000.0,
                                started.elapsed().as_secs_f64()
                            );
                        }
                    }
                    // Blocks in use that overlap (block size from the title's global).
                    if kind == 1 && memory != 0 {
                        let size = u64::from(read16(base as u64 + 0x75df1cc).map_or(0x20000, |m| m[0] as u32));
                        if size_logged != size {
                            size_logged = size;
                            eprintln!("tag watch: pool block size {size:#x}");
                        }
                        for (&b, &rec) in live.range(memory.saturating_sub(size - 1)..memory + size) {
                            if rec != at && pool_logged < 60 {
                                pool_logged += 1;
                                eprintln!(
                                    "tag watch: OVERLAP: record {at:#x} hands out {memory:#x}..{:#x} while record {rec:#x} holds {b:#x}..{:#x} ({:.1} s in)",
                                    memory + size,
                                    b + size,
                                    started.elapsed().as_secs_f64()
                                );
                            }
                        }
                        live.insert(memory, at);
                    }
                    if kind == 2 && memory != 0 && live.get(&memory) == Some(&at) {
                        live.remove(&memory);
                    }
                    if kind == 1 && memory != 0 {
                        if let Some(&other) = owners.get(&memory) {
                            if other != at && records.get(&other).is_some_and(|r| r.0 == 1) && pool_logged < 60 {
                                pool_logged += 1;
                                eprintln!("tag watch: memory {memory:#x} handed out by record {at:#x} while record {other:#x} holds it ({:.1} s in)", started.elapsed().as_secs_f64());
                            }
                        }
                        owners.insert(memory, at);
                    }
                    counts[kind as usize] += 1;
                }
                _ => {}
            }
        }
        if known.len() > 20000 {
            known.clear();
        }
        let mut changed = Vec::new();
        for (&at, &(n, s, t)) in &known {
            match read16(at) {
                Some([n2, s2]) if (n2, s2) != (n, s) => changed.push((at, n, s, n2, s2, t)),
                _ => {}
            }
        }
        for (at, n, s, n2, s2, t) in changed {
            if odd(n2, s2) && !odd(n, s) {
                if odd_logged < 40 {
                    odd_logged += 1;
                    eprintln!(
                        "tag watch: tag {at:#x} went odd {:.0} ms after it was made ({:.1} s in): next {n:#x} -> {n2:#x}, sync {s:#x} -> {s2:#x}",
                        t.elapsed().as_secs_f64() * 1000.0,
                        started.elapsed().as_secs_f64()
                    );
                }
                if fixed[0] == 0 {
                    fixed = [at, at + 8];
                    last_arm = std::time::Instant::now() - std::time::Duration::from_secs(1);
                }
            }
            known.insert(at, (n2, s2, t));
        }
        // Tags went odd 0.4-9 s after they were made: watch the next field
        // of four tags of that age, other ones every 100 ms.
        if last_arm.elapsed() >= std::time::Duration::from_millis(100) {
            let mut pick = [0u64; 4];
            let mut k = 0;
            rotate = rotate.wrapping_add(1);
            let mut aged: Vec<u64> = known
                .iter()
                .filter(|(_, (n, s, t))| !odd(*n, *s) && (300..4000).contains(&t.elapsed().as_millis()))
                .map(|(&a, _)| a)
                .collect();
            aged.sort_unstable();
            if !aged.is_empty() {
                let step = (aged.len() / 4).max(1);
                for i in 0..4.min(aged.len()) {
                    pick[k] = aged[(rotate + i * step) % aged.len()];
                    k += 1;
                }
            }
            let _ = (fixed, newest);
            arm(pick);
            if rotate % 100 == 0 {
                eprintln!("tag watch: {} tags known, {} of the watched age; pool records handed out {}, released {}", known.len(), aged.len(), counts[1], counts[2]);
            }
            last_arm = std::time::Instant::now();
        }
        let hits = HIT_COUNT.load(Ordering::Relaxed).min(HITS.len());
        while hits_logged < hits {
            let h: Vec<u64> = HITS[hits_logged].iter().map(|v| v.load(Ordering::Relaxed)).collect();
            hits_logged += 1;
            let b = base as u64;
            let stack: Vec<String> = h[5..].iter().enumerate().filter(|(i, p)| *i == 0 || (**p >= b && **p < b + 0x1000_0000)).map(|(i, &p)| format!("[{i}]{}", rel(p))).collect();
            let in_stub = (h[0] as usize).wrapping_sub(stub) < 0x100;
            eprintln!(
                "tag watch: write caught at {} (thread {}, dr6 {:#x}) to {:#x}, now {:#x}{}; stack {}",
                rel(h[0]),
                h[1],
                h[2],
                h[3],
                h[4],
                if in_stub { " (the tag stub itself)" } else { "" },
                stack.join(" ")
            );
        }
    }
}

/// One recording stub: `orig` (the bytes it replaces, run first), then
/// `reg | kind` goes into the ring (`mov_rdx_reg`: `mov rdx, <reg>`).
fn stub_code(at: usize, orig: &[u8], mov_rdx_reg: [u8; 3], kind: u8, idx: usize, ring: usize) -> Vec<u8> {
    let mut c: Vec<u8> = orig.to_vec();
    c.extend_from_slice(&[0x9c, 0x50, 0x51, 0x52]); // pushfq; push rax; push rcx; push rdx
    c.extend_from_slice(&mov_rdx_reg);
    c.extend_from_slice(&[0x48, 0x83, 0xca, kind]); // or rdx, kind
    c.extend_from_slice(&[0xb8, 1, 0, 0, 0]); // mov eax, 1
    c.extend_from_slice(&[0xf0, 0x0f, 0xc1, 0x05]); // lock xadd [rip+d], eax
    let d = (idx as i64) - (at + c.len() + 4) as i64;
    c.extend_from_slice(&(d as i32).to_le_bytes());
    c.extend_from_slice(&[0x25, 0xff, 0x0f, 0, 0]); // and eax, 0xfff
    c.extend_from_slice(&[0x48, 0x8d, 0x0d]); // lea rcx, [rip+d]
    let d = (ring as i64) - (at + c.len() + 4) as i64;
    c.extend_from_slice(&(d as i32).to_le_bytes());
    c.extend_from_slice(&[0x48, 0x89, 0x14, 0xc1]); // mov [rcx+rax*8], rdx
    c.extend_from_slice(&[0x5a, 0x59, 0x58, 0x9d, 0xc3]); // pop rdx; pop rcx; pop rax; popfq; ret
    c
}

/// Offsets in the stub page (made absolute in `apply` through `STUB`).
const STUB_IDX_OFF: usize = 0x800;
const STUB_RING_OFF: usize = 0x1000;

/// The pool's hand-out (+0x5c280: `mov [rsi+0x40], rdi; vxorps xmm0, xmm0, xmm0`,
/// rsi the record) and release (+0x24749d0's loop: `mov [rdi+0x18], rsi; mov
/// [rdi+0x50], eax`, rdi the record).
const HAND_OUT: (usize, [u8; 8]) = (0x5c2e4, [0x48, 0x89, 0x7e, 0x40, 0xc5, 0xf8, 0x57, 0xc0]);
const RELEASE: (usize, [u8; 7]) = (0x2474a4f, [0x48, 0x89, 0x77, 0x18, 0x89, 0x47, 0x50]);

/// Patches the tag stores and the pool's hand-out and release of the image
/// at `base` and starts the watch.
///
/// # Safety
/// The image stays mapped and nothing of it runs yet; `near` gives memory
/// within 2 GB of it.
#[cfg(windows)]
pub unsafe fn apply(base: usize, near: impl Fn(usize) -> Option<usize>) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, FlushInstructionCache};
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let same = |at: usize, was: &[u8]| {
        // SAFETY: inside the image (the caller checked its size).
        unsafe { std::slice::from_raw_parts((base + at) as *const u8, was.len()) == was }
    };
    if !SITES.iter().all(|&at| same(at, &WAS)) || !same(HAND_OUT.0, &HAND_OUT.1) || !same(RELEASE.0, &RELEASE.1) {
        return Err("a watched site's bytes are not the ones expected");
    }
    let stub = near(0x20000).ok_or("no memory for the tag stub within 2 GB of the image")?;
    // SAFETY: fresh memory of ours; the image as documented.
    unsafe {
        let mut old = 0;
        if VirtualProtect(stub as *const _, 0x20000, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make the stub executable");
        }
        let (idx, ring) = (stub + STUB_IDX_OFF, stub + STUB_RING_OFF);
        // Tag stub at +0, hand-out at +0x100, release at +0x200.
        let stubs: [(usize, Vec<u8>); 3] = [
            (stub, stub_code(stub, &WAS, [0x4c, 0x89, 0xf2], 0, idx, ring)),             // mov rdx, r14
            (stub + 0x100, stub_code(stub + 0x100, &HAND_OUT.1, [0x48, 0x89, 0xf2], 1, idx, ring)), // mov rdx, rsi
            (stub + 0x200, stub_code(stub + 0x200, &RELEASE.1, [0x48, 0x89, 0xfa], 2, idx, ring)),  // mov rdx, rdi
        ];
        for (at, code) in &stubs {
            std::ptr::copy_nonoverlapping(code.as_ptr(), *at as *mut u8, code.len());
            FlushInstructionCache(GetCurrentProcess(), *at as *const _, code.len());
        }
        let mut sites: Vec<(usize, usize, usize)> = SITES.iter().map(|&a| (a, WAS.len(), stub)).collect();
        sites.push((HAND_OUT.0, HAND_OUT.1.len(), stub + 0x100));
        sites.push((RELEASE.0, RELEASE.1.len(), stub + 0x200));
        for (at, len, to) in sites {
            let p = base + at;
            let rel = (to as i64 - (p + 5) as i64) as i32;
            let mut site = vec![0xe8];
            site.extend_from_slice(&rel.to_le_bytes());
            // Multi-byte nops for the rest.
            match len - 5 {
                6 => site.extend_from_slice(&[0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00]),
                3 => site.extend_from_slice(&[0x0f, 0x1f, 0x00]),
                2 => site.extend_from_slice(&[0x66, 0x90]),
                _ => return Err("no nop of that length"),
            }
            if VirtualProtect(p as *const _, site.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make the code writable");
            }
            std::ptr::copy_nonoverlapping(site.as_ptr(), p as *mut u8, site.len());
            VirtualProtect(p as *const _, site.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), p as *const _, site.len());
        }
        BASE.store(base, Ordering::Relaxed);
        STUB.store(stub, Ordering::Relaxed);
        AddVectoredExceptionHandler(1, Some(on_exception));
    }
    std::thread::Builder::new().name("tag watch".into()).spawn(move || watch(base)).map_err(|_| "no watch thread")?;
    Ok(())
}

/// LOCAL (re-pool), option B: who posts the title's submission jobs
/// (`VICTORY_JOB_WATCH=1`). The submit thread's loop (+0x2481e90) takes jobs
/// from a ring of 96 in its object (count at +0x1b30); a stub at +0x2481ecc
/// (`mov rbx, rcx; movabs rdi, ...`) keeps the object's address, and a data
/// breakpoint on the count on every thread names each writer and its stack.
const JOB_SITE: usize = 0x2481ecc;
const JOB_WAS: [u8; 13] = [0x48, 0x89, 0xcb, 0x48, 0xbf, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff];
static JOB_OBJECT: AtomicUsize = AtomicUsize::new(0);

/// `VICTORY_JOB_WATCH=1`.
pub fn job_asked() -> bool {
    std::env::var("VICTORY_JOB_WATCH").is_ok_and(|v| v.trim() == "1")
}

/// # Safety
/// As [`apply`].
#[cfg(windows)]
pub unsafe fn apply_jobs(base: usize, near: impl Fn(usize) -> Option<usize>) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, FlushInstructionCache};
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: inside the image.
    if unsafe { std::slice::from_raw_parts((base + JOB_SITE) as *const u8, JOB_WAS.len()) } != JOB_WAS {
        return Err("the submit loop's bytes are not the ones expected");
    }
    let stub = near(0x1000).ok_or("no memory for the job stub")?;
    // SAFETY: fresh memory of ours; the image as documented.
    unsafe {
        let mut old = 0;
        if VirtualProtect(stub as *const _, 0x1000, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make the stub executable");
        }
        let mut code = JOB_WAS.to_vec();
        code.extend_from_slice(&[0x48, 0x89, 0x0d]); // mov [rip+d], rcx
        let d = (std::ptr::addr_of!(JOB_OBJECT) as i64) - (stub + code.len() + 4) as i64;
        if i32::try_from(d).is_err() {
            // The static is not within 2 GB: keep the address in the stub's page.
            code.truncate(JOB_WAS.len());
            code.extend_from_slice(&[0x48, 0x89, 0x0d]);
            let d = (stub + 0x800) as i64 - (stub + code.len() + 4) as i64;
            code.extend_from_slice(&(d as i32).to_le_bytes());
            JOB_OBJECT.store(stub + 0x800 | 1, Ordering::Relaxed); // (low bit: indirect)
        } else {
            code.extend_from_slice(&(d as i32).to_le_bytes());
        }
        code.push(0xc3); // ret
        std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len());
        FlushInstructionCache(GetCurrentProcess(), stub as *const _, code.len());
        let p = base + JOB_SITE;
        let rel = (stub as i64 - (p + 5) as i64) as i32;
        let mut site = vec![0xe8];
        site.extend_from_slice(&rel.to_le_bytes());
        site.extend_from_slice(&[0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00]);
        if VirtualProtect(p as *const _, site.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make the code writable");
        }
        std::ptr::copy_nonoverlapping(site.as_ptr(), p as *mut u8, site.len());
        VirtualProtect(p as *const _, site.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), p as *const _, site.len());
        BASE.store(base, Ordering::Relaxed);
        AddVectoredExceptionHandler(1, Some(on_exception));
    }
    std::thread::Builder::new().name("job watch".into()).spawn(move || job_watch(base)).map_err(|_| "no watch thread")?;
    Ok(())
}

#[cfg(windows)]
fn job_watch(base: usize) {
    let rel = |p: u64| if p as usize >= base && (p as usize) < base + 0x1000_0000 { format!("title+{:#x}", p as usize - base) } else { format!("{p:#x}") };
    let object = || {
        let o = JOB_OBJECT.load(Ordering::Relaxed);
        if o & 1 != 0 {
            // SAFETY: the stub's page, ours.
            unsafe { std::ptr::read_volatile((o & !1) as *const usize) }
        } else {
            o
        }
    };
    eprintln!("job watch: on");
    let mut logged = 0;
    let mut last_arm = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut shown = false;
    let mut last_counts = [u32::MAX; 3];
    let mut changes = 0;
    let mut handler_first = false;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let obj = object();
        if obj != 0 {
            // SAFETY: the title's object, alive for the run.
            let c = unsafe { [0x1b2c, 0x1b30, 0x1b34].map(|o| std::ptr::read_volatile((obj + o) as *const u32)) };
            if c != last_counts && changes < 200 {
                changes += 1;
                eprintln!("job watch: fields 0x1b2c/30/34 {:?}; threads armed {}; hits {}", c, ARMED_THREADS.load(Ordering::Relaxed), HIT_COUNT.load(Ordering::Relaxed));
                last_counts = c;
            }
        }
        if obj != 0 && !std::mem::replace(&mut shown, true) {
            eprintln!("job watch: object {obj:#x}, count {}", unsafe { std::ptr::read_volatile((obj + 0x1b30) as *const u32) });
        }
        if obj != 0 && last_arm.elapsed() >= std::time::Duration::from_millis(500) {
            if !std::mem::replace(&mut handler_first, true) {
                // Registered now, after the layer's own handlers: first in line.
                // SAFETY: a plain registration of a handler of ours.
                unsafe { windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(on_exception)) };
            }
            arm([(obj + 0x1b30) as u64, 0, 0, 0]);
            last_arm = std::time::Instant::now();
        }
        let hits = HIT_COUNT.load(Ordering::Relaxed).min(HITS.len());
        while logged < hits {
            let h: Vec<u64> = HITS[logged].iter().map(|v| v.load(Ordering::Relaxed)).collect();
            logged += 1;
            let b = base as u64;
            let stack: Vec<String> = h[5..].iter().enumerate().filter(|(_, p)| **p >= b && **p < b + 0x1000_0000).map(|(i, &p)| format!("[{i}]{}", rel(p))).collect();
            eprintln!("job watch: count written at {} (thread {}), now {:#x}; stack {}", rel(h[0]), h[1], h[4] & 0xffff_ffff, stack.join(" "));
        }
    }
}
