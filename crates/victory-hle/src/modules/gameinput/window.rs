//! The title window's side of the keyboard and mouse controls
//! ([`super::pc_controls`]), run from our window procedure on the title's
//! window thread: raw mouse movement, the wheel, and holding the cursor in
//! the window while it has focus. Nothing here runs with the switch off.
//!
//! Raw mouse input arrives only while the window is in front, which is when
//! the title should see it.
//!
//! Adapted from makita-vi's Makita Launcher (razda-controls.patch, commit
//! a5829c6), GPL-3.0-or-later; changes are listed in the commit that added
//! this file.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    self as wm, ClipCursor, GetClientRect, SetCursor, SetCursorPos,
};

use super::layout::Layout;

static DX: AtomicI32 = AtomicI32::new(0);
static DY: AtomicI32 = AtomicI32::new(0);
/// Wheel movement in the system's units (120 a notch).
static WHEEL: AtomicI32 = AtomicI32::new(0);
/// The cursor is hidden and held in the window.
static CAPTURED: AtomicBool = AtomicBool::new(false);
/// The window is in front.
static FOCUSED: AtomicBool = AtomicBool::new(false);
/// The player freed the cursor with the release key.
static RELEASED: AtomicBool = AtomicBool::new(false);
/// The window raw input goes to.
static TARGET: AtomicUsize = AtomicUsize::new(0);
static RAW_MOUSE_EVENTS: AtomicU64 = AtomicU64::new(0);

fn layout() -> &'static Layout {
    &super::LAYOUT
}

/// The mouse is the title's now: the cursor is held in the window, or
/// holding it is turned off and the window is in front.
fn live() -> bool {
    CAPTURED.load(Ordering::Relaxed) || (!layout().mouse.capture && FOCUSED.load(Ordering::Relaxed))
}

/// Mouse counts and wheel notches since the last call, and whether the mouse
/// is the title's ([`live`]); no movement while it is not.
pub(super) fn take_mouse() -> (i32, i32, i32, bool) {
    let live = live();
    let (dx, dy) = (DX.swap(0, Ordering::Relaxed), DY.swap(0, Ordering::Relaxed));
    // Whole notches; the rest waits for the next call.
    let wheel = WHEEL.load(Ordering::Relaxed) / 120;
    WHEEL.fetch_sub(wheel * 120, Ordering::Relaxed);
    if live {
        (dx, dy, wheel, true)
    } else {
        (0, 0, 0, false)
    }
}

/// Called first for every message of a title window; `Some` answers it.
pub(crate) fn message(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if !super::pc_controls() {
        return None;
    }
    match message {
        wm::WM_ACTIVATE => {
            if wparam & 0xFFFF != wm::WA_INACTIVE as usize {
                focus(hwnd);
            } else {
                unfocus();
            }
        }
        wm::WM_SETFOCUS => focus(hwnd),
        wm::WM_KILLFOCUS => unfocus(),
        wm::WM_DESTROY if hwnd as usize == TARGET.load(Ordering::Relaxed) => release(),
        wm::WM_SIZE | wm::WM_MOVE | wm::WM_WINDOWPOSCHANGED => {
            if CAPTURED.load(Ordering::Relaxed) {
                clip(hwnd);
            }
        }
        wm::WM_LBUTTONDOWN | wm::WM_RBUTTONDOWN => {
            // A click in the window takes the cursor back.
            if RELEASED.swap(false, Ordering::Relaxed) {
                tracing::info!("cursor held again");
            }
            focus(hwnd);
        }
        wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN => {
            let first = lparam & (1 << 30) == 0;
            if first
                && layout()
                    .release_mouse
                    .is_some_and(|k| super::layout::is_key_message(k, wparam, lparam))
            {
                let released = !RELEASED.fetch_xor(true, Ordering::Relaxed);
                tracing::info!(released, "cursor release key");
                if released {
                    release();
                } else {
                    focus(hwnd);
                }
                return Some(0);
            }
        }
        wm::WM_SETCURSOR => {
            if CAPTURED.load(Ordering::Relaxed) && lparam & 0xFFFF == wm::HTCLIENT as isize {
                // SAFETY: a null cursor hides it.
                unsafe { SetCursor(std::ptr::null_mut()) };
                return Some(1);
            }
        }
        wm::WM_MOUSEWHEEL => {
            if FOCUSED.load(Ordering::Relaxed) {
                WHEEL.fetch_add(i32::from((wparam >> 16) as u16 as i16), Ordering::Relaxed);
            }
        }
        wm::WM_INPUT => raw(lparam as HRAWINPUT),
        _ => {}
    }
    None
}

fn focus(hwnd: HWND) {
    // Only the title's top-level window.
    // SAFETY: plain query.
    if unsafe { wm::GetParent(hwnd) } as usize != 0 {
        return;
    }
    FOCUSED.store(true, Ordering::Relaxed);
    if TARGET.swap(hwnd as usize, Ordering::Relaxed) != hwnd as usize {
        register(hwnd);
    }
    if layout().mouse.capture && !RELEASED.load(Ordering::Relaxed) {
        if !CAPTURED.swap(true, Ordering::Relaxed) {
            let key = layout()
                .release_mouse
                .map_or("no key", super::layout::key_name);
            tracing::info!("cursor held in the window ({key} frees it)");
            centre(hwnd);
        }
        clip(hwnd);
        // SAFETY: hides the cursor now, not at its next move.
        unsafe { SetCursor(std::ptr::null_mut()) };
    }
}

fn unfocus() {
    FOCUSED.store(false, Ordering::Relaxed);
    release();
    // Nothing stays held for the title while it is in the background.
    WHEEL.store(0, Ordering::Relaxed);
}

/// Frees the cursor if it is held; see [`super::free_cursor`].
pub(super) fn free_cursor() {
    release();
}

fn release() {
    if CAPTURED.swap(false, Ordering::Relaxed) {
        // SAFETY: a null rectangle frees the cursor.
        unsafe { ClipCursor(std::ptr::null()) };
    }
    DX.store(0, Ordering::Relaxed);
    DY.store(0, Ordering::Relaxed);
}

fn client_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let mut corner = POINT::default();
    let mut far = POINT::default();
    // SAFETY: plain queries on our window.
    unsafe {
        if GetClientRect(hwnd, &mut rect) == 0 {
            return None;
        }
        far.x = rect.right;
        far.y = rect.bottom;
        if ClientToScreen(hwnd, &mut corner) == 0 || ClientToScreen(hwnd, &mut far) == 0 {
            return None;
        }
    }
    (far.x > corner.x && far.y > corner.y).then_some(RECT {
        left: corner.x,
        top: corner.y,
        right: far.x,
        bottom: far.y,
    })
}

fn clip(hwnd: HWND) {
    if let Some(rect) = client_rect(hwnd) {
        // SAFETY: a valid rectangle.
        unsafe { ClipCursor(&rect) };
    }
}

fn centre(hwnd: HWND) {
    if let Some(r) = client_rect(hwnd) {
        // SAFETY: plain call.
        unsafe { SetCursorPos((r.left + r.right) / 2, (r.top + r.bottom) / 2) };
    }
}

/// Raw input for the mouse only (usage page 1, usage 2), to this window.
fn register(hwnd: HWND) {
    let mouse = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 2,
        dwFlags: 0,
        hwndTarget: hwnd,
    };
    // SAFETY: one valid registration.
    let ok = unsafe { RegisterRawInputDevices(&mouse, 1, size_of::<RAWINPUTDEVICE>() as u32) };
    if ok == 0 {
        tracing::warn!("raw mouse input registration failed: no mouse look");
    } else {
        tracing::info!("raw mouse input");
    }
}

fn raw(handle: HRAWINPUT) {
    let header = size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0;
    // SAFETY: asks for the size only.
    unsafe { GetRawInputData(handle, RID_INPUT, std::ptr::null_mut(), &mut size, header) };
    if size == 0 {
        return;
    }
    // u64s: RAWINPUT holds pointers.
    let words = (size as usize)
        .div_ceil(8)
        .max(size_of::<RAWINPUT>().div_ceil(8));
    let mut buffer = vec![0u64; words];
    // SAFETY: room for `size` bytes.
    let got = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            buffer.as_mut_ptr().cast(),
            &mut size,
            header,
        )
    };
    if got == u32::MAX || got < header {
        return;
    }
    // SAFETY: the system wrote a RAWINPUT there.
    let input = unsafe { &*buffer.as_ptr().cast::<RAWINPUT>() };
    if input.header.dwType != RIM_TYPEMOUSE {
        return;
    }
    // SAFETY: a mouse event's data.
    let mouse = unsafe { input.data.mouse };
    // Tablets and remote desktops report positions, not movement.
    if mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0 && live() {
        DX.fetch_add(mouse.lLastX, Ordering::Relaxed);
        DY.fetch_add(mouse.lLastY, Ordering::Relaxed);
    }
    if RAW_MOUSE_EVENTS.fetch_add(1, Ordering::Relaxed) == 0 {
        tracing::info!("first raw mouse event");
    }
}
