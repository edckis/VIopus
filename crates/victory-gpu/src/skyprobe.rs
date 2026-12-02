//! LOCAL (re-pool) diagnosis: a one-frame black sky (`VICTORY_SKY_PROBE=1`).
//!
//! Every presented frame, eight pixels across the top of the title's base
//! plane (6% down) are copied into a ring of read-back slots on the present
//! list; once the card has run a slot it is read, and a frame whose top row
//! is far darker than both the frame before and the frame after it is
//! logged ("sky probe: one-frame dip"). Works in release builds; costs eight
//! one-pixel copies per frame.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const COLS: u32 = 8;
const ROW_COUNT: u32 = 24;
const PIXELS: u32 = COLS * ROW_COUNT;
const SLOT: u64 = 512;
const RING: usize = 16;

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SKY_PROBE").is_ok_and(|v| v.trim() == "1"))
}

/// Dips seen so far (for the stats line).
pub(crate) static DIPS: AtomicU64 = AtomicU64::new(0);

struct Ring {
    buffer: Option<ID3D12Resource>,
    /// Per slot: (frame, flight it rides, format, waiting to be read).
    slots: [(u64, u64, i32, bool); RING],
    next: usize,
    /// (frame, level) of read frames, oldest first.
    levels: VecDeque<(u64, f32)>,
    /// `VICTORY_SKY_PROBE_SAVE`: whole frames, one per slot, and their layout.
    full: Option<ID3D12Resource>,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    full_size: u64,
    /// The previous read frame's pixels and slot.
    last: Vec<f32>,
    last_slot: usize,
    saved: u32,
}

// SAFETY: the read-back buffer is only touched under the mutex; D3D12
// resources are free-threaded.
unsafe impl Send for Ring {}

static RING_STATE: Mutex<Ring> = Mutex::new(Ring {
    buffer: None,
    slots: [(0, 0, 0, false); RING],
    next: 0,
    levels: VecDeque::new(),
    full: None,
    footprint: unsafe { std::mem::zeroed() },
    full_size: 0,
    last: Vec::new(),
    last_slot: 0,
    saved: 0,
});

/// `VICTORY_SKY_PROBE_SAVE=<dir>`: frames where 4 or more probed pixels
/// drop below 35% of the frame before are saved (with that frame) as BMPs.
fn save_dir() -> Option<&'static str> {
    static DIR: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| std::env::var("VICTORY_SKY_PROBE_SAVE").ok()).as_deref()
}

fn save_bmp(path: &str, bytes: &[u8], fp: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT) {
    let (w, h, pitch) = (fp.Footprint.Width as usize, fp.Footprint.Height as usize, fp.Footprint.RowPitch as usize);
    let fmt = fp.Footprint.Format.0;
    let mut out = Vec::with_capacity(54 + w * h * 3 + h * 4);
    let row = (w * 3 + 3) & !3;
    let size = 54 + row * h;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        let src = &bytes[y * pitch..y * pitch + w * 4];
        for x in 0..w {
            let p = &src[x * 4..x * 4 + 4];
            let (r, g, b) = match fmt {
                24 | 25 => {
                    let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    (((v & 0x3ff) >> 2) as u8, (((v >> 10) & 0x3ff) >> 2) as u8, (((v >> 20) & 0x3ff) >> 2) as u8)
                }
                87 | 90 | 91 => (p[2], p[1], p[0]),
                _ => (p[0], p[1], p[2]),
            };
            out.extend_from_slice(&[b, g, r]);
        }
        for _ in w * 3..row {
            out.push(0);
        }
    }
    let _ = std::fs::write(path, out);
}

/// `VICTORY_SKY_PROBE_FILE=<path>`: every read frame's level and pixels, one line each.
fn dump() -> Option<&'static Mutex<std::io::LineWriter<std::fs::File>>> {
    static FILE: std::sync::OnceLock<Option<Mutex<std::io::LineWriter<std::fs::File>>>> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        let path = std::env::var("VICTORY_SKY_PROBE_FILE").ok()?;
        Some(Mutex::new(std::io::LineWriter::new(std::fs::File::create(path).ok()?)))
    })
    .as_ref()
}

fn readable(format: i32) -> bool {
    matches!(format, 24 | 25 | 27..=29 | 87 | 90 | 91)
}

/// Records the copies of frame `frame`'s top pixels from `texture` (in
/// `COPY_SOURCE` if `in_copy_source`, else in `state`, and left so) into a
/// free slot. Returns the slot to pass to [`sent`].
pub(crate) fn record(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
    in_copy_source: bool,
    state: D3D12_RESOURCE_STATES,
    frame: u64,
    finished: u64,
) -> Option<usize> {
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    if !readable(d.Format.0) {
        static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::Relaxed) {
            tracing::warn!(format = d.Format.0, "sky probe: cannot read this format");
        }
        return None;
    }
    let mut ring = RING_STATE.lock().unwrap_or_else(|e| e.into_inner());
    read(&mut ring, finished);
    if ring.buffer.is_none() {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: SLOT * u64::from(PIXELS) * RING as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut buffer,
                )
                .ok()?;
        }
        ring.buffer = buffer;
        tracing::info!("sky probe on (VICTORY_SKY_PROBE=1): {PIXELS} pixels, {COLS} columns x {ROW_COUNT} rows over the top half of every frame");
    }
    let slot = ring.next;
    if ring.slots[slot].3 {
        // The card is far behind: drop the oldest unread frame.
        ring.slots[slot].3 = false;
    }
    ring.next = (slot + 1) % RING;
    let buffer = ring.buffer.clone()?;
    if save_dir().is_some() && ring.full.is_none() {
        let mut fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut total = 0u64;
        // SAFETY: a plain query.
        unsafe { device.GetCopyableFootprints(&d, 0, 1, 0, Some(&mut fp), None, None, Some(&mut total)) };
        let per = (total + 0xffff) & !0xffff;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: per * RING as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let mut full: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        let _ = unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut full) };
        ring.full = full;
        ring.footprint = fp;
        ring.full_size = per;
        tracing::info!(width = fp.Footprint.Width, height = fp.Footprint.Height, per, "sky probe: whole frames kept for saving");
    }
    let full = ring.full.clone().filter(|_| {
        ring.footprint.Footprint.Width as u64 == d.Width && ring.footprint.Footprint.Height == d.Height && ring.footprint.Footprint.Format == d.Format
    });
    let (full_fp, full_size) = (ring.footprint, ring.full_size);
    // SAFETY: an open list; locations naming live resources.
    unsafe {
        if !in_copy_source {
            list.ResourceBarrier(&[crate::host::transition(texture, state, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        }
        for i in 0..PIXELS {
            let y = d.Height * (2 + 2 * (i / COLS)) / 100;
            let x = (2 * (i % COLS) + 1) * d.Width as u32 / (2 * COLS);
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: SLOT * (slot as u64 * u64::from(PIXELS) + u64::from(i)),
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: d.Format,
                            Width: 1,
                            Height: 1,
                            Depth: 1,
                            RowPitch: 256,
                        },
                    },
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let pixel = D3D12_BOX { left: x, top: y, front: 0, right: x + 1, bottom: y + 1, back: 1 };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, Some(&pixel));
        }
        if let Some(full) = &full {
            let mut fp = full_fp;
            fp.Offset = full_size * slot as u64;
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(full),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        }
        if !in_copy_source {
            list.ResourceBarrier(&[crate::host::transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, state)]);
        }
    }
    ring.slots[slot] = (frame, u64::MAX, d.Format.0, true);
    Some(slot)
}

/// The flight that carries `slot` (0: waited for already).
pub(crate) fn sent(slot: usize, flown: u64) {
    let mut ring = RING_STATE.lock().unwrap_or_else(|e| e.into_inner());
    ring.slots[slot].1 = flown;
}

fn rgb(format: i32, p: &[u8]) -> (u8, u8, u8) {
    match format {
        24 | 25 => {
            let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            (((v & 0x3ff) >> 2) as u8, (((v >> 10) & 0x3ff) >> 2) as u8, (((v >> 20) & 0x3ff) >> 2) as u8)
        }
        87 | 90 | 91 => (p[2], p[1], p[0]),
        _ => (p[0], p[1], p[2]),
    }
}

fn level(format: i32, px: &[u8]) -> f32 {
    match format {
        24 | 25 => {
            let v = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
            let c = [v & 0x3ff, (v >> 10) & 0x3ff, (v >> 20) & 0x3ff];
            *c.iter().max().unwrap_or(&0) as f32 / 4.0
        }
        _ => f32::from(px[0].max(px[1]).max(px[2])),
    }
}

/// Reads every slot the card has run, oldest frame first, and logs dips.
fn read(ring: &mut Ring, finished: u64) {
    let Some(buffer) = ring.buffer.clone() else { return };
    let mut ready: Vec<usize> =
        (0..RING).filter(|&i| ring.slots[i].3 && ring.slots[i].1 <= finished).collect();
    if ready.is_empty() {
        return;
    }
    ready.sort_by_key(|&i| ring.slots[i].0);
    let mut data = std::ptr::null_mut();
    // SAFETY: the slots read were run by the card (their flights finished).
    unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() {
            return;
        }
        let bytes = std::slice::from_raw_parts(data.cast::<u8>(), (SLOT * u64::from(PIXELS) * RING as u64) as usize);
        for i in ready {
            let (frame, _, format, _) = ring.slots[i];
            ring.slots[i].3 = false;
            let mut sum = 0.0;
            for p in 0..PIXELS as usize {
                let at = (i * PIXELS as usize + p) * SLOT as usize;
                sum += level(format, &bytes[at..at + 4]);
            }
            ring.levels.push_back((frame, sum / PIXELS as f32));
            if let Some(file) = dump() {
                use std::io::Write;
                let mut px = String::new();
                for p in 0..PIXELS as usize {
                    let at = (i * PIXELS as usize + p) * SLOT as usize;
                    let (r, g, b) = rgb(format, &bytes[at..at + 4]);
                    px.push_str(&format!(" {r:02x}{g:02x}{b:02x}"));
                }
                let mut f = file.lock().unwrap_or_else(|e| e.into_inner());
                let _ = writeln!(f, "{frame} {:.1}{px}", sum / PIXELS as f32);
            }
            if frame % 100 == 0 {
                tracing::info!(frame, level = sum / PIXELS as f32, "sky probe: level");
            }
            let px: Vec<f32> = (0..PIXELS as usize)
                .map(|p| level(format, &bytes[(i * PIXELS as usize + p) * SLOT as usize..][..4]))
                .collect();
            let drops = if ring.last.len() == px.len() {
                px.iter().zip(&ring.last).filter(|(now, before)| **before > 40.0 && **now < 0.35 * **before).count()
            } else {
                0
            };
            if drops >= 12 {
                tracing::warn!(frame, drops, "sky probe: probed pixels dropped at once");
                if let (Some(dir), Some(full)) = (save_dir(), ring.full.clone()) {
                    if ring.saved < 16 {
                        ring.saved += 1;
                        let mut fd = std::ptr::null_mut();
                        if full.Map(0, None, Some(&mut fd)).is_ok() {
                            let all = std::slice::from_raw_parts(fd.cast::<u8>(), (ring.full_size * RING as u64) as usize);
                            let per = ring.full_size as usize;
                            let fp = ring.footprint;
                            save_bmp(&format!("{dir}\\{frame:06}-dip{drops}.bmp"), &all[i * per..(i + 1) * per], &fp);
                            save_bmp(&format!("{dir}\\{:06}-before.bmp", frame - 1), &all[ring.last_slot * per..(ring.last_slot + 1) * per], &fp);
                            full.Unmap(0, None);
                        }
                    }
                }
            }
            ring.last = px;
            ring.last_slot = i;
        }
        buffer.Unmap(0, None);
    }
    while ring.levels.len() > 64 {
        ring.levels.pop_front();
    }
    // Dips: a frame far darker than both neighbours (consecutive frames only).
    static CHECKED: AtomicU64 = AtomicU64::new(0);
    let n = ring.levels.len();
    for k in 1..n.saturating_sub(1) {
        let (f0, a) = ring.levels[k - 1];
        let (f1, b) = ring.levels[k];
        let (f2, c) = ring.levels[k + 1];
        if f1 <= CHECKED.load(Ordering::Relaxed) {
            continue;
        }
        CHECKED.store(f1, Ordering::Relaxed);
        if f1 == f0 + 1 && f2 == f1 + 1 && a > 30.0 && b < 0.4 * a.min(c) {
            let dips = DIPS.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(frame = f1, before = a, level = b, after = c, dips, "sky probe: one-frame dip");
        }
    }
}
