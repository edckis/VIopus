//! LOCAL TESTING ONLY (branch re-pool, never push): the title's command-
//! memory blocks check their wait lists before walking them
//! (`VICTORY_TAG_GUARD=1`).
//!
//! Native-memory port, piece 2 (2026-12-01): the safety net that lets the
//! title's 32-bit graphics heap stay in place (`VICTORY_PORT_LOW=1`).
//!
//! The pool's records (0x58 bytes; block base at `+0x10`, block size the
//! global at title+0x75df1cc, 128 KiB) keep at `+0x48` a list of
//! `{next, sync object, fence value}` nodes that live INSIDE the record's own
//! block: the block acquirers +0x4e9b480 / +0x50b8970 write one at the
//! block's tail, and +0x188430 pushes more, taken from the block's data
//! (`+0x4d9f400`), onto the record that owns the address. When the record
//! is handed out again the acquirer walks the list and calls +0x4e9b530 for
//! each node, which never waits: it only notes the sync object's value as
//! reached. With the heap in place, a 10.5-minute drive crashed in that walk
//! (+0x4e9b54a): a node at block+0xc68 held `0xffff1155, 0xffff1156` where
//! the sync object pointer belongs; under three frames in flight the same
//! walk crashed on tails holding float constants and single-bit bumps.
//!
//! Each walk step (`mov rcx,[r15+8]; mov edx,[r15+0x10]`, +0x4e9b4b2 and
//! +0x50b89a2) becomes a call to a stub that checks the node first: inside
//! the record's own block (`[base, base + size - 0x18]`), 8-byte aligned, its
//! sync object 8-byte aligned between 4 GiB and 1 TiB. A node that fails is
//! swapped for an inert one of ours (no next, a sync object whose value is
//! already met), so the walk ends there; the stub logs the record, the node
//! and the call site in a ring the watcher thread prints.

use std::sync::atomic::{AtomicU64, Ordering};

/// The two walk steps: `mov rcx, [r15 + 8] ; mov edx, [r15 + 0x10]`.
const SITES: [usize; 2] = [0x4e9b4b2, 0x50b89a2];
const WAS: [u8; 8] = [0x49, 0x8b, 0x4f, 0x08, 0x41, 0x8b, 0x57, 0x10];
/// The pool's block size (dword).
const BLOCK_SIZE: usize = 0x75df1cc;

/// Layout of our page: code at 0, then data.
const DUMMY_OBJ: usize = 0x800;
const DUMMY_NODE: usize = 0x840;
const RING_IDX: usize = 0x860;
const RING: usize = 0x880;
const RING_LEN: usize = 32;

static PAGE: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_TAG_GUARD=1`.
pub fn asked() -> bool {
    std::env::var("VICTORY_TAG_GUARD").is_ok_and(|v| v.trim() == "1")
}

/// The stub: checks the node in r15 against the record in rdi, loads rcx and
/// edx as the title would, or swaps in the inert node and logs.
fn stub(block_size: u64, ring_idx: u64, ring: u64, dummy_node: u64) -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    let mut to_bad: Vec<usize> = Vec::new();
    let jcc = |c: &mut Vec<u8>, op: u8, to_bad: &mut Vec<usize>| {
        c.extend_from_slice(&[op, 0]);
        to_bad.push(c.len() - 1);
    };
    c.extend_from_slice(&[0x48, 0x8b, 0x47, 0x10]); // mov rax, [rdi+0x10]   block base
    c.extend_from_slice(&[0x4c, 0x89, 0xf9]); // mov rcx, r15
    c.extend_from_slice(&[0x48, 0x29, 0xc1]); // sub rcx, rax           node - base
    c.extend_from_slice(&[0x48, 0xb8]); // movabs rax, &block size
    c.extend_from_slice(&block_size.to_le_bytes());
    c.extend_from_slice(&[0x8b, 0x00]); // mov eax, [rax]
    c.extend_from_slice(&[0x48, 0x83, 0xe8, 0x18]); // sub rax, 0x18
    c.extend_from_slice(&[0x48, 0x39, 0xc1]); // cmp rcx, rax
    jcc(&mut c, 0x77, &mut to_bad); // ja bad                  (also node < base)
    c.extend_from_slice(&[0x41, 0xf6, 0xc7, 0x07]); // test r15b, 7
    jcc(&mut c, 0x75, &mut to_bad); // jnz bad
    c.extend_from_slice(&[0x49, 0x8b, 0x4f, 0x08]); // mov rcx, [r15+8]      sync object
    c.extend_from_slice(&[0x48, 0x89, 0xc8]); // mov rax, rcx
    c.extend_from_slice(&[0x48, 0xc1, 0xe8, 0x20]); // shr rax, 32
    c.extend_from_slice(&[0xff, 0xc8]); // dec eax
    c.extend_from_slice(&[0x3d, 0xfe, 0x00, 0x00, 0x00]); // cmp eax, 0xfe       high dword 1..=0xff
    jcc(&mut c, 0x77, &mut to_bad); // ja bad
    c.extend_from_slice(&[0xf6, 0xc1, 0x07]); // test cl, 7
    jcc(&mut c, 0x75, &mut to_bad); // jnz bad
    c.extend_from_slice(&[0x41, 0x8b, 0x57, 0x10]); // mov edx, [r15+0x10]
    c.push(0xc3); // ret
    let bad = c.len();
    for at in to_bad {
        c[at] = (bad - (at + 1)) as u8;
    }
    c.extend_from_slice(&[0x48, 0xb8]); // movabs rax, &ring index
    c.extend_from_slice(&ring_idx.to_le_bytes());
    c.extend_from_slice(&[0xb9, 0x01, 0x00, 0x00, 0x00]); // mov ecx, 1
    c.extend_from_slice(&[0xf0, 0x48, 0x0f, 0xc1, 0x08]); // lock xadd [rax], rcx
    c.extend_from_slice(&[0x83, 0xe1, (RING_LEN - 1) as u8]); // and ecx, RING_LEN-1
    c.extend_from_slice(&[0x48, 0xc1, 0xe1, 0x05]); // shl rcx, 5
    c.extend_from_slice(&[0x48, 0xb8]); // movabs rax, &ring
    c.extend_from_slice(&ring.to_le_bytes());
    c.extend_from_slice(&[0x48, 0x01, 0xc8]); // add rax, rcx
    c.extend_from_slice(&[0x48, 0x89, 0x38]); // mov [rax], rdi          record
    c.extend_from_slice(&[0x4c, 0x89, 0x78, 0x08]); // mov [rax+8], r15     node
    c.extend_from_slice(&[0x48, 0x8b, 0x4f, 0x10]); // mov rcx, [rdi+0x10]
    c.extend_from_slice(&[0x48, 0x89, 0x48, 0x10]); // mov [rax+0x10], rcx  block base
    c.extend_from_slice(&[0x48, 0x8b, 0x0c, 0x24]); // mov rcx, [rsp]
    c.extend_from_slice(&[0x48, 0x89, 0x48, 0x18]); // mov [rax+0x18], rcx  site
    c.extend_from_slice(&[0x49, 0xbf]); // movabs r15, &inert node
    c.extend_from_slice(&dummy_node.to_le_bytes());
    c.extend_from_slice(&[0x49, 0x8b, 0x4f, 0x08]); // mov rcx, [r15+8]
    c.extend_from_slice(&[0x31, 0xd2]); // xor edx, edx
    c.push(0xc3); // ret
    c
}

/// Patches the walks of the image at `base` and starts the watcher.
///
/// # Safety
/// The image stays mapped and nothing of it runs yet; `near` gives fresh
/// memory within 2 GB of it.
#[cfg(windows)]
pub unsafe fn apply(base: usize, near: impl Fn(usize) -> Option<usize>) -> Result<usize, &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    for &at in &SITES {
        // SAFETY: inside the image (the caller checked its size).
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, WAS.len()) } != WAS {
            return Err("a walk step's bytes are not the ones expected (another build of the title?)");
        }
    }
    let page = near(0x1000).ok_or("no memory for the stub within 2 GB of the image")?;
    // SAFETY: fresh memory of ours; the image as documented.
    unsafe {
        let mut old = 0;
        if VirtualProtect(page as *const _, 0x1000, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make the stub executable");
        }
        std::ptr::write_bytes((page + DUMMY_OBJ) as *mut u8, 0, 0x1000 - DUMMY_OBJ);
        // The inert node: next 0, sync object ours (value 0 at +0xc), value 0.
        let node = (page + DUMMY_NODE) as *mut u64;
        node.write(0);
        node.add(1).write((page + DUMMY_OBJ) as u64);
        node.add(2).write(0);
        let code = stub((base + BLOCK_SIZE) as u64, (page + RING_IDX) as u64, (page + RING) as u64, (page + DUMMY_NODE) as u64);
        assert!(code.len() < DUMMY_OBJ);
        std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
        FlushInstructionCache(GetCurrentProcess(), page as *const _, 0x1000);
        for &at in &SITES {
            let p = base + at;
            let rel = (page as i64 - (p + 5) as i64) as i32;
            let mut site = vec![0xe8];
            site.extend_from_slice(&rel.to_le_bytes());
            site.extend_from_slice(&[0x0f, 0x1f, 0x00]); // 3-byte nop
            if VirtualProtect(p as *const _, site.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err("Windows would not make the code writable");
            }
            std::ptr::copy_nonoverlapping(site.as_ptr(), p as *mut u8, site.len());
            VirtualProtect(p as *const _, site.len(), old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), p as *const _, site.len());
        }
    }
    PAGE.store(page as u64, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("victory-tagguard".into()).spawn(move || watch(base, page));
    Ok(SITES.len())
}

/// Reads 24 bytes of title memory without faulting.
#[cfg(windows)]
fn read24(at: u64) -> Option<[u64; 3]> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut out = [0u64; 3];
    let mut got = 0usize;
    // SAFETY: ReadProcessMemory checks the address.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), 24, &mut got) };
    (ok != 0 && got == 24).then_some(out)
}

/// Prints each node the stub turned away.
#[cfg(windows)]
fn watch(base: usize, page: usize) {
    let idx = (page + RING_IDX) as *const AtomicU64;
    eprintln!("tag guard: on (walk steps at title+{:#x}, +{:#x} check their nodes)", SITES[0], SITES[1]);
    let mut seen = 0u64;
    let mut ticks = 0u64;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        ticks += 1;
        if ticks % 60 == 20 {
            // The command-block pool's globals (title+0x75df1a0..+0x75df1e0).
            let g: Vec<String> = (0..8).map(|i| read24((base + 0x75df1a0 + i * 8) as u64).map_or("?".into(), |w| format!("{:#x}", w[0]))).collect();
            eprintln!("tag guard: pool globals at title+0x75df1a0: {}", g.join(" "));
        }
        // SAFETY: our page, written by the stub with lock xadd.
        let now = unsafe { &*idx }.load(Ordering::Acquire);
        if now == seen {
            continue;
        }
        if now - seen > RING_LEN as u64 {
            eprintln!("tag guard: {} bad nodes not shown (ring overrun)", now - seen - RING_LEN as u64);
            seen = now - RING_LEN as u64;
        }
        // (A slot may be half written while we read it: diagnostics only.)
        std::thread::sleep(std::time::Duration::from_millis(5));
        while seen < now {
            let slot = (page + RING + (seen as usize % RING_LEN) * 32) as *const u64;
            // SAFETY: our page.
            let [record, node, block, site] = unsafe { [0, 1, 2, 3].map(|i| std::ptr::read_volatile(slot.add(i))) };
            let content = read24(node).map_or("unreadable".to_string(), |w| format!("{:#x} {:#x} {:#x}", w[0], w[1], w[2]));
            eprintln!(
                "tag guard: bad wait-list node #{} turned away at title+{:#x}: record {record:#x} block {block:#x} node {node:#x} (block+{:#x}) holds {content}",
                seen + 1,
                site.wrapping_sub(base as u64 + 5),
                node.wrapping_sub(block)
            );
            seen += 1;
        }
    }
}

/// Bad nodes turned away since the start.
pub fn turned_away() -> u64 {
    let page = PAGE.load(Ordering::Relaxed);
    if page == 0 {
        return 0;
    }
    // SAFETY: our page.
    unsafe { &*((page as usize + RING_IDX) as *const AtomicU64) }.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn stub_jumps_land_on_the_bad_path() {
        let c = super::stub(0x1111, 0x2222, 0x3333, 0x4444);
        eprintln!("stub {}", c.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let ret = c.iter().position(|&b| b == 0xc3).unwrap();
        let bad = ret + 1;
        // Every short conditional jump before the first ret goes to `bad`.
        let mut jumps = 0;
        for i in 0..ret {
            if (c[i] == 0x77 || c[i] == 0x75) && i + 2 + c[i + 1] as usize == bad {
                jumps += 1;
            }
        }
        assert_eq!(jumps, 4);
        assert_eq!(*c.last().unwrap(), 0xc3);
    }
}
