//! LOCAL TESTING ONLY (branch re-pool): upper-bound switches that turn on in
//! the middle of a run, once the world is loaded (port plan, step 0.1).
//!
//! `VICTORY_KILL` lists what to switch off: `refresh`, `landing`, `cbv`,
//! `watch`, `textures`, or `all`. Nothing changes until the file named by
//! `VICTORY_KILL_FILE` exists; removing it turns everything back on. A thread
//! looks for the file twice a second. The picture breaks while it is on: the
//! point is the frame rate a layer without these costs could reach.

use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};

pub(crate) const REFRESH: u32 = 1;
pub(crate) const LANDING: u32 = 2;
pub(crate) const CBV: u32 = 4;
pub(crate) const WATCH: u32 = 8;
pub(crate) const TEXTURES: u32 = 16;

static ON: AtomicU32 = AtomicU32::new(0);
static START: Once = Once::new();

/// Whether `what` is switched off right now.
#[inline]
pub(crate) fn on(what: u32) -> bool {
    START.call_once(start);
    ON.load(Ordering::Relaxed) & what != 0
}

fn start() {
    let Some(list) = std::env::var_os("VICTORY_KILL") else { return };
    let Some(file) = std::env::var_os("VICTORY_KILL_FILE") else { return };
    let mask = names(&list.to_string_lossy());
    if mask == 0 {
        return;
    }
    let file = std::path::PathBuf::from(file);
    let _ = std::thread::Builder::new().name("victory-kill".into()).spawn(move || {
        // The file's text, if it names switches, picks those instead.
        let mut was = 0;
        loop {
            let now = match std::fs::read_to_string(&file) {
                Ok(text) if names(&text) != 0 => names(&text),
                Ok(_) => mask,
                Err(_) => 0,
            };
            if now != was {
                ON.store(now, Ordering::Relaxed);
                tracing::warn!("kill switches now {now:#x} (0 = all on; the picture may break)");
                was = now;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

fn names(list: &str) -> u32 {
    let mut mask = 0;
    for name in list.split([',', '+', '\n', '\r']) {
        mask |= match name.trim() {
            "refresh" => REFRESH,
            "landing" => LANDING,
            "cbv" => CBV,
            "watch" => WATCH,
            "textures" => TEXTURES,
            "all" => REFRESH | LANDING | CBV | WATCH | TEXTURES,
            _ => 0,
        };
    }
    mask
}
