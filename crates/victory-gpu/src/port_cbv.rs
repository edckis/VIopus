//! Renderer port #5: the title's constant buffers read by the card where the
//! title has them (`VICTORY_PORT_CBV=1`, off by default; read in [`on`]).
//!
//! What the console allows: a constant buffer anywhere on 16 bytes. What
//! D3D12 asks: a constant buffer view on 256. So the layer made every
//! constant buffer a draw's tables name afresh at each submission: a copy of
//! its bytes (out of title memory, on the CPU) into upload memory of its own
//! on 256, and a view of that ([`crate::draw`]'s tables, `defer_constants`):
//! ~23,000 a frame of the city, ~9 MB, and as many steps of the submitting
//! thread. With renderer port 1 (`VICTORY_PORT_CONSTANTS=1`) the memory they
//! are copied out of is the card's to read in place already.
//!
//! What is done here instead: shaders are translated to read constant buffers
//! as raw bytes (`victory_shader::emit::constants_raw`): a table's through
//! the raw twin of its slot, a root one as a root SRV. A raw view starts on 16
//! bytes, a root SRV on 4. So a constant buffer of a table in title memory in
//! place is a raw view of the title's bytes, made in the twin of its slot,
//! and nothing is copied or done at submission; a root one is bound at its
//! address as root SRVs are. Constant buffers anywhere else are copied as
//! before (the twin of their slot is a raw view of the copy, as it was).
//! The twin of a title slot that holds a constant buffer view is a raw view
//! of its bytes too (it was a constant buffer view: a raw read through one
//! on AMD has no end).
//!
//! What it assumes: what the card reads of a constant buffer at a draw is
//! what the title's CPU wrote before it submitted, as for every other title
//! buffer in place (renderer port 1): before, the copy at submission was
//! taken then whatever the title wrote after. The title writes its constants
//! into a ring it waits on its fences for.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether renderer port #5 is on: the shaders' side
/// (`victory_shader::emit::constants_raw`) and the host's views follow the
/// same switch.
pub(crate) fn on() -> bool {
    victory_shader::emit::constants_raw()
}

/// Whether a table's constant buffer in title memory in place is given to the
/// card where it is (on with the port; `VICTORY_PORT_CBV_PLACE=0`: copied as
/// before, and read through the raw twin all the same). With
/// `VICTORY_AB=<s>,VICTORY_PORT_CBV_PLACE` (diagnostics builds) on and off
/// while the title runs: both sides measured in one run.
pub(crate) fn in_place_on() -> bool {
    on() && crate::toggled!("VICTORY_PORT_CBV_PLACE")
}

/// Since the last line: tables' constant buffers given in place, their bytes;
/// copied as before because not in place, because not on 16 bytes; title
/// slots' constant buffers whose twin is a raw view.
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A table's constant buffer of `size` bytes was given in place.
pub(crate) fn in_place(size: u32) {
    STATS[0].fetch_add(1, Relaxed);
    STATS[1].fetch_add(u64::from(size), Relaxed);
}

/// A table's constant buffer was copied as before: `aligned` false when it
/// is in place but not on 16 bytes.
pub(crate) fn copied(aligned: bool) {
    STATS[if aligned { 2 } else { 3 }].fetch_add(1, Relaxed);
}

/// A title slot's constant buffer view got a raw twin.
pub(crate) fn twinned() {
    STATS[4].fetch_add(1, Relaxed);
}

/// Whether a constant buffer at host address `gpu` can be a raw view of
/// those bytes: on 16 bytes.
pub(crate) fn raw_ok(gpu: u64) -> bool {
    gpu.is_multiple_of(16)
}

/// LOCAL TESTING ONLY (`VICTORY_CBV_WINDOWS=1`): a table's constant buffer
/// that no host buffer holds is read in place too when its memory is private
/// memory committed whole (the title's constant ring, in its write-combined
/// graphics memory): a window of 4 MiB around it is placed where the title
/// has it, once, and kept (that memory is never given back). The host buffer
/// and the host GPU address of `address`.
pub(crate) fn window_for(address: u64, size: u32) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, u64)> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_CBV_WINDOWS").is_some_and(|v| v == "1")) || address == 0 {
        return None;
    }
    type Windows = std::collections::BTreeMap<u64, (u64, Option<crate::inplace::Placed>)>;
    static WINDOWS: std::sync::Mutex<Windows> = std::sync::Mutex::new(std::collections::BTreeMap::new());
    let end = address + u64::from(size.max(1));
    let mut windows = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
    // A window made (or refused) before that holds it.
    if let Some((&start, (len, placed))) = windows.range(..=address).next_back()
        && end <= start + len
    {
        return placed.as_ref().map(|p| (p.buffer.clone(), p.gpu + (address - start)));
    }
    // The largest window around it that is private memory committed whole.
    for shift in [22u32, 20, 18, 16] {
        let len = 1u64 << shift;
        let start = address & !(len - 1);
        if end > start + len || !crate::inplace::private_whole(start as usize, len as usize) {
            continue;
        }
        let placed = crate::inplace::place_for(start, len, true);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 8 {
            tracing::info!(start = format_args!("{start:#x}"), len, placed = placed.is_some(), "LOCAL constant ring window in place");
        }
        let got = placed.as_ref().map(|p| (p.buffer.clone(), p.gpu + (address - start)));
        windows.insert(start, (len, placed));
        return got;
    }
    // Not private memory committed whole even for 64 KiB: said for the first few
    // above 4 GiB (the low ones are the 32-bit graphics heap, kept a copy).
    static SAID: AtomicU64 = AtomicU64::new(0);
    if address >= 1 << 32 && SAID.fetch_add(1, Relaxed) < 12 {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
        tracing::info!(
            address = format_args!("{address:#x}"),
            state = format_args!("{:#x}", info.State),
            kind = format_args!("{:#x}", info.Type),
            protect = format_args!("{:#x}", info.Protect),
            region = format_args!("{:#x}+{:#x}", info.BaseAddress as usize, info.RegionSize),
            "LOCAL constant ring: no window"
        );
    }
    let start = address & !0xffff;
    windows.insert(start, (1 << 16, None));
    None
}

/// LOCAL TESTING ONLY: one in 64 constant buffers copied for want of a host
/// buffer: the allocation they lie in (base, kind, protection), whether
/// it is private memory committed whole, alignment and size; every 10 s.
pub(crate) fn census(address: u64, size: u32) {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    static N: AtomicU64 = AtomicU64::new(0);
    type Key = (usize, u32, u32, bool);
    static SEEN: std::sync::Mutex<Option<(std::collections::HashMap<Key, (u64, u64, [u64; 4])>, std::time::Instant)>> = std::sync::Mutex::new(None);
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_CBV_CENSUS").is_some()) || !N.fetch_add(1, Relaxed).is_multiple_of(64) {
        return;
    }
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let known = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) } != 0;
    let whole = crate::inplace::private_whole(address as usize, size as usize);
    let key = if known { (info.AllocationBase as usize, info.Type, info.AllocationProtect, whole) } else { (0, 0, 0, whole) };
    let align = if address % 256 == 0 { 0 } else if address % 64 == 0 { 1 } else if address % 16 == 0 { 2 } else { 3 };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let (map, since) = seen.get_or_insert_with(|| (Default::default(), std::time::Instant::now()));
    let e = map.entry(key).or_insert((0, 0, [0; 4]));
    e.0 += 1;
    e.1 += u64::from(size);
    e.2[align] += 1;
    if since.elapsed().as_secs() >= 10 {
        let mut all: Vec<_> = map.drain().collect();
        all.sort_by_key(|e| std::cmp::Reverse(e.1.0));
        for ((base, kind, protect, whole), (n, bytes, aligns)) in all.into_iter().take(8) {
            tracing::info!(
                samples = n,
                avg_bytes = bytes / n.max(1),
                base = format_args!("{base:#x}"),
                kind = format_args!("{kind:#x}"),
                protect = format_args!("{protect:#x}"),
                private_whole = whole,
                on_256 = aligns[0], on_64 = aligns[1], on_16 = aligns[2], other = aligns[3],
                "LOCAL constant buffers copied for want of a host buffer"
            );
        }
        *since = std::time::Instant::now();
    }
}

/// For the frame-rate line.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames.max(1e-9)).collect();
    tracing::info!(
        "renderer port 5 (VICTORY_PORT_CBV=1) per frame: {:.0} tables' constant buffers read by the card in place ({:.1} KB not copied, \
         no step at submission); copied as before: {:.0} not in place, {:.0} not on 16 bytes; {:.0} title slots' constant buffers with a raw twin",
        s[0],
        s[1] / 1024.0,
        s[2],
        s[3],
        s[4],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_views_need_sixteen_bytes() {
        assert!(raw_ok(0x3500_0010));
        assert!(raw_ok(0x3500_0100));
        assert!(!raw_ok(0x3500_0008));
        assert!(!raw_ok(0x3500_0004));
    }
}
