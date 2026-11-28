//! LOCAL TESTING ONLY (branch re-pool, never push): one more frame in
//! flight for game_scarlett_master.exe v1.0.2.1 (`VICTORY_FRAMES_AHEAD=1`).
//!
//! At the end of each frame the title's frame sync (+0x2474740) keeps the
//! frame's sync object in a ring of two (`[+0x75ddb60 + (frame & 1) * 8]`)
//! and waits for every frame but the newest (`frames - waited >= 2`). With
//! the layer's latency on every hand-off the card and the title then take
//! turns. The patch moves the ring to four slots of our own, waits only
//! for frames older than the last two, and keeps the count of waited frames
//! the loop reached (instead of setting it to the newest).
//!
//! Nothing else of the title reads the ring or its two counters (a scan of
//! the whole code for references to +0x75ddb60..+0x75ddb80).

use std::sync::atomic::{AtomicUsize, Ordering};

const FUNC: usize = 0x2474740;
/// `lea rbx, [rip + disp32]` at FUNC+0x39: the ring.
const LEA: usize = 0x2474779;
/// (offset, bytes the build has, bytes put there)
const EDITS: [(usize, &[u8], &[u8]); 5] = [
    (0x2474785, &[0x83, 0xe0, 0x01], &[0x83, 0xe0, 0x03]), // and eax, 1 -> 3 (store)
    (0x2474794, &[0x83, 0xfd, 0x02], &[0x83, 0xfd, 0x03]), // cmp ebp, 2 -> 3
    (0x247479b, &[0x83, 0xe0, 0x01], &[0x83, 0xe0, 0x03]), // and eax, 1 -> 3 (wait)
    (0x24747b3, &[0x83, 0xfd, 0x01], &[0x83, 0xfd, 0x02]), // loop while ebp > 1 -> > 2
    (0x24747b8, &[0x89, 0xf7], &[0x66, 0x90]),             // mov edi, esi -> nop
];

static RING: AtomicUsize = AtomicUsize::new(0);

/// `VICTORY_FRAMES_AHEAD=1`: the patch is wanted.
pub fn asked() -> bool {
    std::env::var("VICTORY_FRAMES_AHEAD").is_ok_and(|v| v.trim() == "1")
}

/// Where the ring of four is (0 before [`apply`]).
pub fn ring() -> usize {
    RING.load(Ordering::Relaxed)
}

/// Read-write memory within 2 GB of the image.
#[cfg(windows)]
unsafe fn near(base: usize, size: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    let mut at = (base + size + 0x10_0000 + 0xffff) & !0xffff;
    for _ in 0..4096 {
        // SAFETY: asks for fresh memory at a free address, or gets null.
        let got = unsafe { VirtualAlloc(at as *const _, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        if got != 0 {
            return (got.abs_diff(base) < (1 << 31) - (1 << 26)).then_some(got);
        }
        at += 0x1_0000;
    }
    None
}

/// Patches the frame sync of the image at `base` (`size` bytes).
///
/// # Safety
/// The image stays mapped and nothing of it runs yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if size < 0x75ddb80 {
        return Err("the image is smaller than this build's");
    }
    // SAFETY: inside the image (checked above).
    let lea = unsafe { std::slice::from_raw_parts((base + LEA) as *const u8, 7) };
    let disp = i32::from_le_bytes([lea[3], lea[4], lea[5], lea[6]]);
    if lea[..3] != [0x48, 0x8d, 0x1d] || (LEA as i64 + 7 + i64::from(disp)) as usize != 0x75ddb60 {
        return Err("the ring's lea is not the one expected (another build?)");
    }
    for (at, was, _) in EDITS {
        // SAFETY: inside the image.
        let code = unsafe { std::slice::from_raw_parts((base + at) as *const u8, was.len()) };
        if code != was {
            return Err("the frame sync's bytes are not the ones expected (another build?)");
        }
    }
    // SAFETY: as documented; nothing runs yet.
    unsafe {
        let ring = near(base, size).ok_or("no memory for the ring within 2 GB of the image")?;
        std::ptr::write_bytes(ring as *mut u8, 0xff, 32);
        RING.store(ring, Ordering::Relaxed);
        let rel = (ring as i64 - (base + LEA + 7) as i64) as i32;
        let mut patches: Vec<(usize, Vec<u8>)> = vec![(LEA + 3, rel.to_le_bytes().to_vec())];
        patches.extend(EDITS.iter().map(|(at, _, now)| (*at, now.to_vec())));
        for (at, bytes) in patches {
            let p = base + at;
            let mut old = 0;
            if VirtualProtect(p as *const _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make the code writable");
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
            VirtualProtect(p as *const _, bytes.len(), old, &mut old);
        }
        FlushInstructionCache(GetCurrentProcess(), (base + FUNC) as *const _, 0x130);
    }
    Ok(())
}
