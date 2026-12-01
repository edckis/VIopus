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
    tracing::info!(total, unknown = s.unknown, chains = s.chains.len(), "map owner (VICTORY_MAP_OWNER): guard faults since the start by who mapped the block; the most: {}", top.join(" | "));
}
