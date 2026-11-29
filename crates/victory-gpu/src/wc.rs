//! Title memory the console's CPU reaches write-combined or uncached
//! (protection bits 0x400 / 0x200): memory the title writes and the card
//! reads, and that the title does not read back (on the console such reads
//! are slow too). With `VICTORY_WC_NO_LANDING=1` what the card writes there
//! is not copied back into title memory after each submission.
//!
//! Only large commits are noted (16 MiB and up: the title's pools, committed
//! once and kept), so memory freed and given out again for something else
//! is not mistaken for them.

use std::sync::RwLock;

static RANGES: RwLock<Vec<(u64, u64)>> = RwLock::new(Vec::new());

/// Smallest commit noted.
const LEAST: u64 = 16 << 20;

/// Whether the switch is on.
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WC_NO_LANDING").is_some_and(|v| v == "1"))
}

/// The title committed `len` bytes at `at` write-combined or uncached.
pub fn note(at: u64, len: u64) {
    if !on() || len < LEAST {
        return;
    }
    let mut ranges = RANGES.write().unwrap_or_else(|e| e.into_inner());
    ranges.push((at, at + len));
    tracing::info!(at = format_args!("{at:#x}"), mb = len >> 20, "write-combined title memory: what the card writes there is not copied back (VICTORY_WC_NO_LANDING)");
}

/// Whether `[at, at + len)` lies wholly in such memory.
pub(crate) fn holds(at: u64, len: u64) -> bool {
    if !on() {
        return false;
    }
    let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner());
    ranges.iter().any(|&(a, b)| a <= at && at.saturating_add(len) <= b)
}

static SKIPPED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// A landing of `len` bytes was left out.
pub(crate) fn skipped(len: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    if SKIPPED[0].fetch_add(1, Relaxed).is_power_of_two() {
        tracing::info!(landings = SKIPPED[0].load(Relaxed), mb = SKIPPED[1].load(Relaxed) >> 20, "write-combined memory: landings left out so far (VICTORY_WC_NO_LANDING)");
    }
    SKIPPED[1].fetch_add(len, Relaxed);
}
