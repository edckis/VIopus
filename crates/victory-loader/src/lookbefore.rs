//! LOCAL TESTING ONLY (branch re-pool, never push): the title's "drawn"
//! flags set only when not set yet (`VICTORY_LOOK_BEFORE=1`).
//!
//! First piece of the native-memory port (2026-12-01). The title's streamed
//! resources keep their CPU-side objects in the same pages as their GPU data,
//! so the layer guards those pages, and the title's code marks objects as
//! used every frame: `or byte [r9+0x9e], 1` at +0x4e9d2ae (in +0x4e9d290,
//! called by +0x4e9d060) and `or byte [rX+0x31], 0x80` over the sub-objects
//! of four lists in +0x4e9d800. In fault books at 110/130 s those stores
//! made 7,500-8,000 of the ~20,500 faults per 40 frames (240 blocks that fault
//! in nearly every frame), and with VICTORY_STORE_BESIDE the layer counted
//! them as changing nothing: +0x4e9d821 1,030,997 times against 338 that set
//! the bit, +0x4e9d2ae 775,518 against 29, +0x4e9d84f 186,405 against 0.
//!
//! Each store becomes a call to a stub that tests the bit first and stores
//! only when it is clear: the same memory afterwards, no write when there is
//! nothing to write, so no fault. (The title's `or` is not atomic either; a
//! clear of the bit by another thread races the same way as before.)

/// (site, bytes there, register for the stub: the test and the `or`).
struct Site {
    at: usize,
    was: &'static [u8],
    /// test byte [reg+disp], imm ; jnz +len(or) ; <was> ; ret
    test: &'static [u8],
}

const SITES: [Site; 5] = [
    // or byte ptr [r9 + 0x9e], 1  /  test byte ptr [r9 + 0x9e], 1
    Site { at: 0x4e9d2ae, was: &[0x41, 0x80, 0x89, 0x9e, 0x00, 0x00, 0x00, 0x01], test: &[0x41, 0xf6, 0x81, 0x9e, 0x00, 0x00, 0x00, 0x01] },
    // or byte ptr [r9 + 0x31], 0x80  /  test byte ptr [r9 + 0x31], 0x80
    Site { at: 0x4e9d821, was: &[0x41, 0x80, 0x49, 0x31, 0x80], test: &[0x41, 0xf6, 0x41, 0x31, 0x80] },
    Site { at: 0x4e9d84f, was: &[0x41, 0x80, 0x49, 0x31, 0x80], test: &[0x41, 0xf6, 0x41, 0x31, 0x80] },
    Site { at: 0x4e9d87d, was: &[0x41, 0x80, 0x49, 0x31, 0x80], test: &[0x41, 0xf6, 0x41, 0x31, 0x80] },
    // or byte ptr [r8 + 0x31], 0x80  /  test byte ptr [r8 + 0x31], 0x80
    Site { at: 0x4e9d8aa, was: &[0x41, 0x80, 0x48, 0x31, 0x80], test: &[0x41, 0xf6, 0x40, 0x31, 0x80] },
];

/// `VICTORY_LOOK_BEFORE=1`.
pub fn asked() -> bool {
    std::env::var("VICTORY_LOOK_BEFORE").is_ok_and(|v| v.trim() == "1")
}

/// The stub for one site: test, skip the store if set, store, return.
fn stub(site: &Site) -> Vec<u8> {
    let mut c = site.test.to_vec();
    c.extend_from_slice(&[0x75, site.was.len() as u8]); // jnz over the store
    c.extend_from_slice(site.was);
    c.push(0xc3); // ret
    c
}

/// Patches the sites of the image at `base`.
///
/// # Safety
/// The image stays mapped and nothing of it runs yet; `near` gives fresh
/// memory within 2 GB of it.
#[cfg(windows)]
pub unsafe fn apply(base: usize, near: impl Fn(usize) -> Option<usize>) -> Result<usize, &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    for s in &SITES {
        // SAFETY: inside the image (the caller checked its size).
        if unsafe { std::slice::from_raw_parts((base + s.at) as *const u8, s.was.len()) } != s.was {
            return Err("a flag store's bytes are not the ones expected (another build of the title?)");
        }
    }
    let page = near(0x1000).ok_or("no memory for the stubs within 2 GB of the image")?;
    // SAFETY: fresh memory of ours; the image as documented.
    unsafe {
        let mut old = 0;
        if VirtualProtect(page as *const _, 0x1000, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make the stubs executable");
        }
        let mut at = page;
        for s in &SITES {
            let code = stub(s);
            std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
            let p = base + s.at;
            let rel = (at as i64 - (p + 5) as i64) as i32;
            let mut site = vec![0xe8];
            site.extend_from_slice(&rel.to_le_bytes());
            match s.was.len() - 5 {
                0 => {}
                3 => site.extend_from_slice(&[0x0f, 0x1f, 0x00]),
                _ => return Err("no nop of that length"),
            }
            if VirtualProtect(p as *const _, site.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make the code writable");
            }
            std::ptr::copy_nonoverlapping(site.as_ptr(), p as *mut u8, site.len());
            VirtualProtect(p as *const _, site.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), p as *const _, site.len());
            at += (code.len() + 15) & !15;
        }
        FlushInstructionCache(GetCurrentProcess(), page as *const _, 0x1000);
    }
    Ok(SITES.len())
}

#[cfg(test)]
mod tests {
    #[test]
    fn stubs_test_then_store() {
        let s = super::stub(&super::SITES[0]);
        assert_eq!(&s[..8], super::SITES[0].test);
        assert_eq!(&s[8..10], &[0x75, 8]);
        assert_eq!(&s[10..18], super::SITES[0].was);
        assert_eq!(s[18], 0xc3);
    }
}
