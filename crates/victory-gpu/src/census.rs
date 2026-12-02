//! LOCAL (re-pool) diagnosis: one frame's draws, on demand
//! (`VICTORY_CENSUS=<folder>`). When `<folder>\go` appears or changes, the
//! frame after next is written to `<folder>\census-<frame>.txt`: one line per
//! draw call the title made (kind, the pipeline's shaders, its counts, and
//! whether the host ran it). Release builds too.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

fn folder() -> Option<&'static str> {
    static DIR: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| std::env::var("VICTORY_CENSUS").ok().filter(|v| !v.is_empty())).as_deref()
}

/// The frame being counted (0: none), the last frame the go file was
/// looked at, and its last modification seen.
static ARMED: AtomicU64 = AtomicU64::new(0);
static LOOKED: AtomicU64 = AtomicU64::new(0);
static SEEN: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);
static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn look(dir: &str, frame: u64) {
    if LOOKED.swap(frame, Ordering::Relaxed) == frame {
        return;
    }
    let armed = ARMED.load(Ordering::Relaxed);
    if armed != 0 && frame > armed {
        let lines = std::mem::take(&mut *LINES.lock().unwrap_or_else(|e| e.into_inner()));
        let path = format!("{dir}\\census-{armed}.txt");
        let _ = std::fs::write(&path, lines.join("\n"));
        tracing::warn!(frame = armed, draws = lines.len(), path, "census written");
        ARMED.store(0, Ordering::Relaxed);
        return;
    }
    if armed != 0 {
        return;
    }
    let Ok(modified) = std::fs::metadata(format!("{dir}\\go")).and_then(|m| m.modified()) else {
        return;
    };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if *seen != Some(modified) {
        *seen = Some(modified);
        ARMED.store(frame + 2, Ordering::Relaxed);
        tracing::warn!(frame = frame + 2, "census armed");
    }
}

/// A draw call of `kind` with pipeline `pipeline` and counts `a`, `b`.
pub(crate) fn note(pipeline: usize, kind: &str, a: u32, b: u32, ran: bool) {
    let Some(dir) = folder() else { return };
    let frame = crate::frame::current();
    look(dir, frame);
    if ARMED.load(Ordering::Relaxed) != frame {
        return;
    }
    let name = crate::pipeline::host_pipeline(pipeline as crate::object::This)
        .map_or_else(|| format!("(no host pipeline {pipeline:#x})"), |p| p.name.clone());
    let line = format!("{kind}\t{a}\t{b}\t{}\t{name}", if ran { "ran" } else { "DROPPED" });
    LINES.lock().unwrap_or_else(|e| e.into_inner()).push(line);
}

pub(crate) static NOTES: AtomicU64 = AtomicU64::new(0);
