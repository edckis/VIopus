//! LOCAL (re-pool) diagnostics for the native-memory port
//! (`VICTORY_MAP_OWNER=1`): who mapped the title memory its guard faults land
//! in. The title's page mappings (`XMemMapPhysicalPages` and its scatter form)
//! tell the 64 KiB blocks they map and the call chain that asked
//! ([`mapped`]); a guard fault counts against the chain that mapped its block
//! last ([`faulted`]); the log line names the chains with the most faults.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

#[derive(Default)]
struct State {
    /// Block (address >> 16) -> chain id.
    owner: HashMap<u64, u32>,
    /// Chains (raw return addresses), by id.
    chains: Vec<[usize; 6]>,
    ids: HashMap<[usize; 6], u32>,
    /// Per chain: faults, bytes mapped, calls.
    counts: Vec<[u64; 3]>,
    /// Faults on blocks no mapping told of.
    unknown: u64,
    /// Per chain: the first eight ranges it mapped.
    ranges: Vec<Vec<(usize, usize)>>,
    /// Who of ours guarded blocks below 4 GiB: our call chain -> blocks.
    guarders: HashMap<[usize; 10], u64>,
    /// Bytes landed (copied back from the card) by the chain that mapped
    /// them (`u32::MAX`: none told of), and pieces.
    landed: HashMap<u32, [u64; 2]>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// `VICTORY_MAP_OWNER=1`.
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MAP_OWNER").is_some_and(|v| v == "1"))
}

/// `[address, address + len)` was mapped by the call chain `chain`.
pub fn mapped(address: usize, len: usize, chain: [usize; 6]) {
    if !on() || len == 0 {
        return;
    }
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let s = s.get_or_insert_with(State::default);
    let id = match s.ids.get(&chain) {
        Some(&id) => id,
        None => {
            let id = s.chains.len() as u32;
            s.chains.push(chain);
            s.ids.insert(chain, id);
            s.counts.push([0; 3]);
            s.ranges.push(Vec::new());
            id
        }
    };
    s.counts[id as usize][1] += len as u64;
    s.counts[id as usize][2] += 1;
    if s.ranges[id as usize].len() < 8 {
        s.ranges[id as usize].push((address, len));
    }
    for block in (address >> 16)..=((address + len - 1) >> 16) {
        s.owner.insert(block as u64, id);
    }
}

/// A guard fault opened `block` (in 64 KiB blocks).
pub(crate) fn faulted(block: usize) {
    if !on() {
        return;
    }
    // (try_lock: never wait inside the fault handler; a missed count is fine.)
    let Ok(mut s) = STATE.try_lock() else { return };
    let Some(s) = s.as_mut() else { return };
    match s.owner.get(&(block as u64)) {
        Some(&id) => s.counts[id as usize][0] += 1,
        None => s.unknown += 1,
    }
}

/// The layer is guarding blocks `[from, to)` (64 KiB blocks): below 4 GiB,
/// counted by our call chain that asked.
pub(crate) fn guarding(from: usize, to: usize) {
    if !on() || from >= (1usize << 32) / crate::watch::BLOCK_PUB {
        return;
    }
    let mut frames = [std::ptr::null_mut(); 10];
    // SAFETY: a buffer of the length given.
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace(1, 10, frames.as_mut_ptr(), std::ptr::null_mut()) };
    let chain = frames.map(|f| f as usize);
    let Ok(mut s) = STATE.try_lock() else { return };
    let s = s.get_or_insert_with(State::default);
    *s.guarders.entry(chain).or_insert(0) += (to - from) as u64;
}

/// The card's writes `[at, at + len)` are being landed in title memory.
pub(crate) fn landed(at: usize, len: usize) {
    if !on() {
        return;
    }
    let Ok(mut s) = STATE.try_lock() else { return };
    let s = s.get_or_insert_with(State::default);
    let id = s.owner.get(&((at >> 16) as u64)).copied().unwrap_or(u32::MAX);
    let e = s.landed.entry(id).or_insert([0; 2]);
    e[0] += len as u64;
    e[1] += 1;
}

/// The log line (`crate::copystat::log`).
pub(crate) fn log() {
    static ONCE_BASE: AtomicBool = AtomicBool::new(false);
    if !on() {
        return;
    }
    let s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = s.as_ref() else { return };
    let mut order: Vec<usize> = (0..s.counts.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(s.counts[i][0]));
    let total: u64 = s.counts.iter().map(|c| c[0]).sum::<u64>() + s.unknown;
    let _ = ONCE_BASE.swap(true, Relaxed);
    let top: Vec<String> = order
        .iter()
        .take(12)
        .map(|&i| format!("faults {} mapped {} MB in {} calls by {:x?} at {:x?}", s.counts[i][0], s.counts[i][1] >> 20, s.counts[i][2], s.chains[i], s.ranges[i]))
        .collect();
    let mut l: Vec<(&u32, &[u64; 2])> = s.landed.iter().collect();
    l.sort_by_key(|(_, n)| std::cmp::Reverse(n[0]));
    for (id, n) in l.iter().take(6) {
        let who = s.chains.get(**id as usize).map_or("no mapping told of".to_string(), |c| format!("{c:x?} (first ranges {:x?})", &s.ranges[**id as usize][..s.ranges[**id as usize].len().min(3)]));
        tracing::info!("map owner: landed {} MB in {} pieces since the start into memory mapped by {who}", n[0] >> 20, n[1]);
    }
    let mut g: Vec<(&[usize; 10], &u64)> = s.guarders.iter().collect();
    g.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
    for (chain, n) in g.iter().take(8) {
        tracing::info!("map owner: blocks below 4 GiB guarded {n} times by our chain {:x?}", chain);
    }
    tracing::info!(total, unknown = s.unknown, chains = s.chains.len(), "map owner (VICTORY_MAP_OWNER): guard faults since the start by who mapped the block; the most: {}", top.join(" | "));
}
