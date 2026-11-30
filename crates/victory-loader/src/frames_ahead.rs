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

/// `VICTORY_FRAMES_AHEAD=1`: the patch is wanted (`2`: and the command-memory
/// fence poll waits, [`POLL`]).
pub fn asked() -> bool {
    std::env::var("VICTORY_FRAMES_AHEAD").is_ok_and(|v| v.trim() == "1" || v.trim() == "2")
}

/// `VICTORY_FRAMES_AHEAD=2`.
fn poll_waits() -> bool {
    std::env::var("VICTORY_FRAMES_AHEAD").is_ok_and(|v| v.trim() == "2")
}

/// The title's command-memory fence poll (+0x4e9b530, called by the block
/// allocators +0x4e9b480 and +0x50b8970 before a block is given out again):
/// it reads the fence (`GetCompletedValue`, vtable +0x40) only to look for
/// a lost device and then marks the block's tag done, trusting its two-frame
/// rhythm. With three frames in flight the card still ran an older frame's
/// work in a block given out again (2026-11-30: its tags corrupted, bits
/// set by the card). `2` makes it wait: `mov rcx,[rsi]; mov rax,[rcx]; call
/// [rax+0x40]; mov ecx,eax; call +0x4e9b660` (16 bytes) becomes a call to a
/// stub that, when the value is short of the tag's (ebx; as the title
/// compares, 32-bit difference), waits as the layer can (SetEventOnCompletion
/// without an event), then goes on the same.
const POLL: usize = 0x4e9b575;
const POLL_WAS: [u8; 16] = [0x48, 0x8b, 0x0e, 0x48, 0x8b, 0x01, 0xff, 0x50, 0x40, 0x89, 0xc1, 0xe8, 0xdb, 0x00, 0x00, 0x00];
/// The title's lost-device check the poll went on to.
const POLL_CHECK: usize = 0x4e9b660;

/// Where the ring of four is (0 before [`apply`]).
pub fn ring() -> usize {
    RING.load(Ordering::Relaxed)
}

/// Read-write memory within 2 GB of the image.
#[cfg(windows)]
pub(crate) unsafe fn near(base: usize, size: usize, len: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    let mut at = (base + size + 0x10_0000 + 0xffff) & !0xffff;
    for _ in 0..4096 {
        // SAFETY: asks for fresh memory at a free address, or gets null.
        let got = unsafe { VirtualAlloc(at as *const _, len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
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
    if poll_waits() {
        // SAFETY: inside the image (checked above).
        let code = unsafe { std::slice::from_raw_parts((base + POLL) as *const u8, POLL_WAS.len()) };
        if code != POLL_WAS {
            return Err("the command-memory fence poll's bytes are not the ones expected");
        }
    }
    // SAFETY: as documented; nothing runs yet.
    unsafe {
        let ring = near(base, size, 4096).ok_or("no memory for the ring within 2 GB of the image")?;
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
        if poll_waits() {
            let stub = near(base, size, 4096).ok_or("no memory for the poll stub within 2 GB of the image")?;
            let mut old = 0;
            if VirtualProtect(stub as *const _, 4096, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make the stub executable");
            }
            let mut code: Vec<u8> = vec![
                0x48, 0x83, 0xec, 0x28, // sub rsp, 0x28
                0x48, 0x8b, 0x0e, // mov rcx, [rsi]
                0x48, 0x8b, 0x01, // mov rax, [rcx]
                0xff, 0x50, 0x40, // call [rax+0x40] (GetCompletedValue)
                0x89, 0xd9, // mov ecx, ebx
                0x29, 0xc1, // sub ecx, eax
                0x85, 0xc9, // test ecx, ecx
                0x7e, 0x17, // jle done (+23)
                // Not reached: the layer's blocking wait (SetEventOnCompletion
                // with no event sends and settles what it holds; returns at
                // once if the signal is not sent yet).
                0x48, 0x8b, 0x0e, // mov rcx, [rsi]
                0x48, 0x8b, 0x01, // mov rax, [rcx]
                0x89, 0xda, // mov edx, ebx
                0x45, 0x31, 0xc0, // xor r8d, r8d
                0xff, 0x50, 0x48, // call [rax+0x48]
                0x48, 0x8b, 0x0e, // mov rcx, [rsi]
                0x48, 0x8b, 0x01, // mov rax, [rcx]
                0xff, 0x50, 0x40, // call [rax+0x40]
                0x48, 0x83, 0xc4, 0x28, // done: add rsp, 0x28
                0x89, 0xc1, // mov ecx, eax
                0xe9, // jmp the title's check (rel32 below)
            ];
            let rel = ((base + POLL_CHECK) as i64 - (stub + code.len() + 4) as i64) as i32;
            code.extend_from_slice(&rel.to_le_bytes());
            std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len());
            let call = ((stub as i64) - (base + POLL + 5) as i64) as i32;
            let mut site = vec![0xe8];
            site.extend_from_slice(&call.to_le_bytes());
            site.extend_from_slice(&[0x0f, 0x1f, 0x44, 0x00, 0x00, 0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00]);
            let p = base + POLL;
            if VirtualProtect(p as *const _, site.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make the code writable");
            }
            std::ptr::copy_nonoverlapping(site.as_ptr(), p as *mut u8, site.len());
            VirtualProtect(p as *const _, site.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), p as *const _, site.len());
            FlushInstructionCache(GetCurrentProcess(), stub as *const _, code.len());
        }
        if crate::tagwatch::asked() {
            // SAFETY: as documented.
            crate::tagwatch::apply(base, |len| near(base, size, len))?;
        }
    }
    Ok(())
}

/// [`near`] for other local patches.
#[cfg(windows)]
pub fn near_pub(base: usize, size: usize, len: usize) -> Option<usize> {
    // SAFETY: asks for fresh memory.
    unsafe { near(base, size, len) }
}
