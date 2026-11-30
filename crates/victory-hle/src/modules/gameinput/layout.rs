//! Keyboard and mouse on the stand-in pad (`VICTORY_PC_CONTROLS=1`): a layout
//! file says which keys and mouse buttons press which pad input, and the
//! mouse moves the right stick together with the keys bound to it. The
//! built-in layout ([`DEFAULT`]) is the stand-in pad's own keyboard table
//! (`FALLBACK_BUTTONS`, Z and C on the triggers, W A S D and I J K L on the
//! sticks) with the two mouse buttons added to the triggers.
//!
//! Adapted from makita-vi's Makita Launcher (razda-controls.patch, commit
//! a5829c6), GPL-3.0-or-later; changes are listed in the commit that added
//! this file.

use std::time::Duration;

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// Input codes: Windows virtual keys (mouse buttons are 0x01, 0x02, 0x04,
/// 0x05, 0x06), and the wheel above them.
pub(super) type Code = u16;
pub(super) const WHEEL_UP: Code = 0x100;
pub(super) const WHEEL_DOWN: Code = 0x101;
/// Mouse button virtual keys.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const MOUSE_BUTTONS: [u8; 5] = [0x01, 0x02, 0x04, 0x05, 0x06];
/// The key that frees the cursor when a file names none.
const F1: Code = 0x70;

/// What a key does on the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Button(u32),
    LeftTrigger,
    RightTrigger,
    /// Stick (false left, true right) and direction: 0 up, 1 down, 2 left, 3 right.
    Stick(bool, u8),
    /// Holds the left stick at half way.
    Walk,
}

const TARGETS: [(&str, Target); 27] = [
    ("A", Target::Button(A)),
    ("B", Target::Button(B)),
    ("X", Target::Button(X)),
    ("Y", Target::Button(Y)),
    ("LB", Target::Button(LEFT_SHOULDER)),
    ("RB", Target::Button(RIGHT_SHOULDER)),
    ("LT", Target::LeftTrigger),
    ("RT", Target::RightTrigger),
    ("LS", Target::Button(LEFT_STICK)),
    ("RS", Target::Button(RIGHT_STICK)),
    ("Up", Target::Button(UP)),
    ("Down", Target::Button(DOWN)),
    ("Left", Target::Button(LEFT)),
    ("Right", Target::Button(RIGHT)),
    ("Menu", Target::Button(MENU)),
    ("View", Target::Button(VIEW)),
    ("LeftUp", Target::Stick(false, 0)),
    ("LeftDown", Target::Stick(false, 1)),
    ("LeftLeft", Target::Stick(false, 2)),
    ("LeftRight", Target::Stick(false, 3)),
    ("RightUp", Target::Stick(true, 0)),
    ("RightDown", Target::Stick(true, 1)),
    ("RightLeft", Target::Stick(true, 2)),
    ("RightRight", Target::Stick(true, 3)),
    ("Walk", Target::Walk),
    // Common spellings.
    ("Start", Target::Button(MENU)),
    ("Back", Target::Button(VIEW)),
];

/// Key names (case does not matter) and their virtual keys.
const KEYS: &[(&str, Code)] = &[
    ("Mouse1", 0x01),
    ("Mouse2", 0x02),
    ("Mouse3", 0x04),
    ("Mouse4", 0x05),
    ("Mouse5", 0x06),
    ("WheelUp", WHEEL_UP),
    ("WheelDown", WHEEL_DOWN),
    ("Backspace", 0x08),
    ("Tab", 0x09),
    ("Enter", 0x0D),
    ("Pause", 0x13),
    ("CapsLock", 0x14),
    ("Esc", 0x1B),
    ("Escape", 0x1B),
    ("Space", 0x20),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("End", 0x23),
    ("Home", 0x24),
    ("Left", 0x25),
    ("Up", 0x26),
    ("Right", 0x27),
    ("Down", 0x28),
    ("Insert", 0x2D),
    ("Delete", 0x2E),
    ("Num0", 0x60),
    ("Num1", 0x61),
    ("Num2", 0x62),
    ("Num3", 0x63),
    ("Num4", 0x64),
    ("Num5", 0x65),
    ("Num6", 0x66),
    ("Num7", 0x67),
    ("Num8", 0x68),
    ("Num9", 0x69),
    ("NumMul", 0x6A),
    ("NumAdd", 0x6B),
    ("NumSub", 0x6D),
    ("NumDecimal", 0x6E),
    ("NumDiv", 0x6F),
    ("LShift", 0xA0),
    ("RShift", 0xA1),
    ("LCtrl", 0xA2),
    ("RCtrl", 0xA3),
    ("LAlt", 0xA4),
    ("RAlt", 0xA5),
    ("Semicolon", 0xBA),
    ("Equals", 0xBB),
    ("Comma", 0xBC),
    ("Minus", 0xBD),
    ("Period", 0xBE),
    ("Slash", 0xBF),
    ("Grave", 0xC0),
    ("LBracket", 0xDB),
    ("Backslash", 0xDC),
    ("RBracket", 0xDD),
    ("Quote", 0xDE),
];

pub(super) fn key_code(name: &str) -> Option<Code> {
    let name = name.trim();
    let bytes = name.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphanumeric() {
        return Some(Code::from(bytes[0].to_ascii_uppercase()));
    }
    if let Some(n) = name
        .strip_prefix(['F', 'f'])
        .and_then(|n| n.parse::<u16>().ok())
        .filter(|n| (1..=24).contains(n))
    {
        return Some(0x6F + n);
    }
    KEYS.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|&(_, code)| code)
}

/// A code's name in the layout file.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn key_name(code: Code) -> &'static str {
    const F: [&str; 24] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14",
        "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];
    const CHARS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    match code {
        0x70..=0x87 => F[usize::from(code - 0x70)],
        0x30..=0x39 => &CHARS[usize::from(code - 0x30)..][..1],
        0x41..=0x5A => &CHARS[usize::from(code - 0x41 + 10)..][..1],
        _ => KEYS
            .iter()
            .find(|&&(_, c)| c == code)
            .map_or("?", |&(n, _)| n),
    }
}

/// Whether a key-down message's `wparam` and `lparam` are the key `code`.
/// Key messages carry Shift, Ctrl and Alt without their side (0x10 to
/// 0x12, never 0xA0 to 0xA5); the scan code tells the two Shifts apart and
/// the extended-key bit the two Ctrls and Alts.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn is_key_message(code: Code, wparam: usize, lparam: isize) -> bool {
    let scan = (lparam >> 16) & 0xFF;
    let extended = lparam & (1 << 24) != 0;
    match code {
        0xA0 => wparam == 0x10 && scan != 0x36,
        0xA1 => wparam == 0x10 && scan == 0x36,
        0xA2 => wparam == 0x11 && !extended,
        0xA3 => wparam == 0x11 && extended,
        0xA4 => wparam == 0x12 && !extended,
        0xA5 => wparam == 0x12 && extended,
        _ => usize::from(code) == wparam,
    }
}

/// The mouse button `vk` (read from the physical buttons) as the user means
/// it, with the system's primary and secondary buttons `swapped` or not.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn logical_button(vk: u8, swapped: bool) -> u8 {
    match (vk, swapped) {
        (0x01, true) => 0x02,
        (0x02, true) => 0x01,
        _ => vk,
    }
}

fn target(name: &str) -> Option<Target> {
    TARGETS
        .iter()
        .find(|(t, _)| t.eq_ignore_ascii_case(name.trim()))
        .map(|&(_, t)| t)
}

/// The built-in layout, and the text written to `input.ini` when there is
/// none, for the user to edit.
pub(super) const DEFAULT: &str = r#"# Keyboard and mouse on the pad the title sees (VICTORY_PC_CONTROLS=1).
# Edit, save, and start the title again. One line per pad input:
#     <pad input> = <key>, <key>, ...
# An empty right side unbinds it; a pad input or setting the file leaves out
# keeps its built-in keys or value. A line that is not understood makes the
# whole file count as missing: the built-in layout is used and the log says
# which line. Delete this file to get the built-in layout back.
#
# Pad inputs: A B X Y LB RB LT RT LS RS (stick clicks) Up Down Left Right
#   (d-pad) Menu View, LeftUp LeftDown LeftLeft LeftRight (left stick),
#   RightUp RightDown RightLeft RightRight (right stick; the mouse moves it
#   too), Walk (the left stick only half way).
# Keys: A-Z 0-9 F1-F24 Esc Tab Enter Space Backspace CapsLock LShift RShift
#   LCtrl RCtrl LAlt RAlt Up Down Left Right Insert Delete Home End PageUp
#   PageDown Num0-Num9 NumAdd NumSub NumMul NumDiv NumDecimal Minus Equals
#   LBracket RBracket Semicolon Quote Comma Period Slash Backslash Grave,
#   Mouse1 (left) Mouse2 (right) Mouse3 (middle) Mouse4 Mouse5 WheelUp WheelDown.
#
# A gamepad works at the same time; the two are merged.

[foot]
LeftUp = W
LeftDown = S
LeftLeft = A
LeftRight = D
RightUp = I
RightDown = K
RightLeft = J
RightRight = L
LT = Z, Mouse2
RT = C, Mouse1
A = Enter
B = Backspace
X = X
Y = Y
LB = Q
RB = E
LS = F
RS = H
Up = Up
Down = Down
Left = Left
Right = Right
Menu = Esc
View = Tab
Walk =

[mouse]
# 1.0: the right stick is fully over at 1200 mouse counts a second.
sensitivity = 1.0
invert_y = false
# Where the title's own stick dead zone ends: the smallest movement starts here.
deadzone = 0.2
# Higher is smoother and slower to stop.
smoothing_ms = 35
# 1 is linear; above 1 small movements are finer.
curve = 1.0
# Hide and hold the cursor in the window while it has focus.
capture = true

[options]
# Frees the cursor (and takes it back); a keyboard key, not a mouse button
# or the wheel. With capture on there is always one: F1 when this is empty.
release_mouse = F1
# How long one wheel notch holds its pad input.
wheel_pulse_ms = 150
"#;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct MouseSettings {
    pub sensitivity: f32,
    pub invert_y: bool,
    pub deadzone: f32,
    pub smoothing: Duration,
    pub curve: f32,
    pub capture: bool,
}

impl Default for MouseSettings {
    fn default() -> Self {
        MouseSettings {
            sensitivity: 1.0,
            invert_y: false,
            deadzone: 0.2,
            smoothing: Duration::from_millis(35),
            curve: 1.0,
            capture: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Layout {
    pub foot: Vec<(Target, Vec<Code>)>,
    pub mouse: MouseSettings,
    pub release_mouse: Option<Code>,
    pub wheel_pulse: Duration,
}

impl Default for Layout {
    fn default() -> Self {
        Layout::parse(DEFAULT).0
    }
}

impl Layout {
    /// The layout in `text`, and a note for each line not understood (its
    /// number and why, never its text: notes go to the log). What `text`
    /// leaves out is the built-in layout's.
    pub fn parse(text: &str) -> (Layout, Vec<String>) {
        let built_in = Layout::parse_over(Vec::new(), DEFAULT).0.foot;
        Layout::parse_over(built_in, text)
    }

    /// [`Layout::parse`] with `foot` as the bindings before the file's.
    fn parse_over(foot: Vec<(Target, Vec<Code>)>, text: &str) -> (Layout, Vec<String>) {
        let mut layout = Layout {
            foot,
            mouse: MouseSettings::default(),
            release_mouse: None,
            wheel_pulse: Duration::from_millis(150),
        };
        let mut notes = Vec::new();
        let mut section = String::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_ascii_lowercase();
                if !matches!(section.as_str(), "foot" | "mouse" | "options") {
                    notes.push(format!("line {}: unknown section", number + 1));
                }
                continue;
            }
            let mut note = |what: &str| notes.push(format!("line {}: {what}", number + 1));
            let Some((key, value)) = line.split_once('=') else {
                note("no '='");
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let flag = || match value.to_ascii_lowercase().as_str() {
                "true" | "yes" | "on" | "1" => Some(true),
                "false" | "no" | "off" | "0" => Some(false),
                _ => None,
            };
            let number = || {
                value
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite() && *v >= 0.0)
            };
            let millis = |v: f32| Duration::from_micros((f64::from(v) * 1000.0).round() as u64);
            match section.as_str() {
                "foot" => {
                    let Some(target) = target(key) else {
                        note("unknown pad input");
                        continue;
                    };
                    let mut codes = Vec::new();
                    for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                        match key_code(name) {
                            Some(code) => codes.push(code),
                            None => note("unknown key"),
                        }
                    }
                    match layout.foot.iter_mut().find(|(t, _)| *t == target) {
                        Some((_, bound)) => *bound = codes,
                        None => layout.foot.push((target, codes)),
                    }
                }
                "mouse" => {
                    let m = &mut layout.mouse;
                    let ok = match key.to_ascii_lowercase().as_str() {
                        "sensitivity" => number().map(|v| m.sensitivity = v),
                        "invert_y" => flag().map(|v| m.invert_y = v),
                        "deadzone" => number().filter(|v| *v < 1.0).map(|v| m.deadzone = v),
                        "smoothing_ms" => number().map(|v| m.smoothing = millis(v)),
                        "curve" => number().filter(|v| *v > 0.0).map(|v| m.curve = v),
                        "capture" => flag().map(|v| m.capture = v),
                        _ => None,
                    };
                    if ok.is_none() {
                        note("not understood");
                    }
                }
                "options" => {
                    let ok = match key.to_ascii_lowercase().as_str() {
                        "release_mouse" if value.is_empty() => {
                            layout.release_mouse = None;
                            Some(())
                        }
                        // Mouse buttons and the wheel never come as key-down messages.
                        "release_mouse" => key_code(value)
                            .filter(|c| (0x08..0x100).contains(c))
                            .map(|c| layout.release_mouse = Some(c)),
                        "wheel_pulse_ms" => number().map(|v| layout.wheel_pulse = millis(v)),
                        _ => None,
                    };
                    if ok.is_none() {
                        note("not understood");
                    }
                }
                _ => note("outside a known section"),
            }
        }
        // A held cursor can always be freed.
        if layout.mouse.capture && layout.release_mouse.is_none() {
            layout.release_mouse = Some(F1);
        }
        (layout, notes)
    }

    /// The codes bound to `target`.
    fn codes(&self, target: Target) -> &[Code] {
        self.foot
            .iter()
            .find(|(t, _)| *t == target)
            .map_or(&[], |(_, c)| c.as_slice())
    }

    /// The pad that `held` keys (and wheel pulses) and the mouse's stick
    /// make. Keys give full axes, diagonals included, as the keyboard table
    /// does; on the right stick, keys and mouse join axis by axis, the one
    /// pushed further counting (the rule of `merged`).
    pub fn pad(&self, held: &[Code], mouse: (f32, f32)) -> PadState {
        let on = |t: Target| self.codes(t).iter().any(|c| held.contains(c));
        let axis = |t: Target| if on(t) { 1.0 } else { 0.0 };
        let mut buttons = 0;
        for &(_, t) in &TARGETS {
            if let Target::Button(bit) = t
                && on(t)
            {
                buttons |= bit;
            }
        }
        let stick = |right: bool| {
            let x = axis(Target::Stick(right, 3)) - axis(Target::Stick(right, 2));
            let y = axis(Target::Stick(right, 0)) - axis(Target::Stick(right, 1));
            (x, y)
        };
        let (mut lx, mut ly) = stick(false);
        if on(Target::Walk) {
            lx *= 0.5;
            ly *= 0.5;
        }
        let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
        let (kx, ky) = stick(true);
        PadState {
            buttons,
            left_trigger: axis(Target::LeftTrigger),
            right_trigger: axis(Target::RightTrigger),
            left_x: lx,
            left_y: ly,
            right_x: further(kx, mouse.0),
            right_y: further(ky, mouse.1),
        }
    }
}

/// Mouse movement as a stick: counts a second, smoothed, then scaled so the
/// smallest movement already passes the title's dead zone.
#[derive(Default)]
pub(super) struct MouseStick {
    /// Smoothed speed, counts a second (x right, y down).
    speed: (f32, f32),
}

/// Counts a second that put the stick fully over at sensitivity 1.
const FULL_SPEED: f32 = 1200.0;

impl MouseStick {
    pub fn update(
        &mut self,
        settings: &MouseSettings,
        dx: i32,
        dy: i32,
        dt: Duration,
    ) -> (f32, f32) {
        let dt = dt.as_secs_f32().max(1e-4);
        let blend = if settings.smoothing.is_zero() {
            1.0
        } else {
            1.0 - (-dt / settings.smoothing.as_secs_f32()).exp()
        };
        let target = (dx as f32 / dt, dy as f32 / dt);
        self.speed.0 += (target.0 - self.speed.0) * blend;
        self.speed.1 += (target.1 - self.speed.1) * blend;
        let full = FULL_SPEED / settings.sensitivity.max(0.01);
        let (x, y) = (self.speed.0 / full, self.speed.1 / full);
        let length = f32::hypot(x, y);
        if length < 0.01 {
            self.speed = if dx == 0 && dy == 0 {
                (0.0, 0.0)
            } else {
                self.speed
            };
            return (0.0, 0.0);
        }
        let shaped = length.min(1.0).powf(settings.curve);
        let out = settings.deadzone + (1.0 - settings.deadzone) * shaped;
        let scale = out / length;
        // Up on the stick is positive; the mouse's y grows downwards.
        let y = if settings.invert_y { y } else { -y };
        (x * scale, y * scale)
    }
}

/// Wheel notches as presses of a fixed length, one after another with a gap,
/// so a title that reads the pad a few times a second sees each.
#[derive(Default)]
pub(super) struct Wheel {
    queue: i32,
    /// The code held and until when (µs), then the gap's end.
    holding: Option<(Code, u64)>,
    gap_until: u64,
}

impl Wheel {
    /// Adds `notches` (up positive) and returns the code held at `now` (µs).
    pub fn update(&mut self, notches: i32, now: u64, pulse: Duration) -> Option<Code> {
        // A turn the other way drops what is left of the last one.
        if notches != 0 && self.queue.signum() == -notches.signum() {
            self.queue = 0;
        }
        self.queue = (self.queue + notches).clamp(-8, 8);
        let pulse = pulse.as_micros() as u64;
        if let Some((code, until)) = self.holding {
            if now < until {
                return Some(code);
            }
            self.holding = None;
            self.gap_until = until + pulse / 2;
        }
        if self.queue == 0 || now < self.gap_until {
            return None;
        }
        let code = if self.queue > 0 { WHEEL_UP } else { WHEEL_DOWN };
        self.queue -= self.queue.signum();
        self.holding = Some((code, now + pulse));
        Some(code)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FALLBACK_BUTTONS, KeyState, fallback};
    use super::*;

    fn code(c: u8) -> Code {
        Code::from(c)
    }

    /// The stand-in pad's keyboard table for these keys, as dev has it.
    fn table(keys: &[u8]) -> PadState {
        let keys: Vec<KeyState> = keys
            .iter()
            .map(|&virtual_key| KeyState {
                virtual_key,
                ..Default::default()
            })
            .collect();
        fallback(&keys)
    }

    /// Every key the keyboard table uses: its buttons, the triggers, the sticks.
    fn table_keys() -> Vec<u8> {
        let mut keys: Vec<u8> = FALLBACK_BUTTONS.iter().map(|&(vk, _)| vk).collect();
        keys.extend(*b"ZCWASDIJKL");
        keys
    }

    #[test]
    fn the_default_file_parses_without_notes() {
        let (layout, notes) = Layout::parse(DEFAULT);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(layout.release_mouse, Some(F1));
        assert_eq!(layout.mouse, MouseSettings::default());
        assert_eq!(layout.wheel_pulse, Duration::from_millis(150));
    }

    /// Requirement: every key that works without the switch works the same
    /// with it (and so do scripted keys, which arrive as keys).
    #[test]
    fn the_default_layout_is_the_keyboard_table() {
        let layout = Layout::default();
        let keys = table_keys();
        assert_eq!(keys.len(), 24);
        for &a in &keys {
            assert_eq!(
                layout.pad(&[code(a)], (0.0, 0.0)),
                table(&[a]),
                "key {a:#x}"
            );
            for &b in &keys {
                assert_eq!(
                    layout.pad(&[code(a), code(b)], (0.0, 0.0)),
                    table(&[a, b]),
                    "keys {a:#x} {b:#x}"
                );
            }
        }
        assert_eq!(
            layout.pad(
                &keys.iter().map(|&k| code(k)).collect::<Vec<_>>(),
                (0.0, 0.0)
            ),
            table(&keys)
        );
    }

    /// Requirement: left click and C pull the right trigger, right click and
    /// Z the left one.
    #[test]
    fn mouse_buttons_pull_the_triggers_as_well_as_z_and_c() {
        let layout = Layout::default();
        let (mouse1, mouse2) = (0x01, 0x02);
        for held in [vec![mouse2], vec![code(b'Z')], vec![mouse2, code(b'Z')]] {
            let pad = layout.pad(&held, (0.0, 0.0));
            assert_eq!(
                (pad.left_trigger, pad.right_trigger),
                (1.0, 0.0),
                "{held:?}"
            );
        }
        for held in [vec![mouse1], vec![code(b'C')], vec![mouse1, code(b'C')]] {
            let pad = layout.pad(&held, (0.0, 0.0));
            assert_eq!(
                (pad.left_trigger, pad.right_trigger),
                (0.0, 1.0),
                "{held:?}"
            );
        }
        let both = layout.pad(&[mouse1, mouse2], (0.0, 0.0));
        assert_eq!((both.left_trigger, both.right_trigger), (1.0, 1.0));
        assert_eq!(both.buttons, 0);
    }

    /// Requirement: I J K L still move the camera, and the mouse moves it
    /// too, at the same time.
    #[test]
    fn keys_and_mouse_move_the_camera_together() {
        let layout = Layout::default();
        let i_j_k_l = [
            (b'I', (0.0, 1.0)),
            (b'K', (0.0, -1.0)),
            (b'J', (-1.0, 0.0)),
            (b'L', (1.0, 0.0)),
        ];
        for (key, stick) in i_j_k_l {
            let pad = layout.pad(&[code(key)], (0.0, 0.0));
            assert_eq!((pad.right_x, pad.right_y), stick);
        }
        // The mouse alone.
        let pad = layout.pad(&[], (0.4, -0.3));
        assert_eq!((pad.right_x, pad.right_y), (0.4, -0.3));
        // L held, mouse up: the key's x and the mouse's y.
        let pad = layout.pad(&[code(b'L')], (0.1, 0.6));
        assert_eq!((pad.right_x, pad.right_y), (1.0, 0.6));
        // Opposite ways: the one pushed further.
        let pad = layout.pad(&[code(b'J')], (0.5, 0.0));
        assert_eq!(pad.right_x, -1.0);
        // The left stick never takes the mouse.
        assert_eq!(layout.pad(&[], (0.4, 0.4)).left_x, 0.0);
    }

    #[test]
    fn diagonals_are_not_shortened() {
        let layout = Layout::default();
        let pad = layout.pad(
            &[code(b'W'), code(b'D'), code(b'I'), code(b'L')],
            (0.0, 0.0),
        );
        assert_eq!(
            (pad.left_x, pad.left_y, pad.right_x, pad.right_y),
            (1.0, 1.0, 1.0, 1.0)
        );
    }

    #[test]
    fn no_default_key_beyond_the_keyboard_table() {
        let layout = Layout::default();
        let table = table_keys();
        let others = (0x01..=0xFE_u16)
            .chain([WHEEL_UP, WHEEL_DOWN])
            .filter(|&c| !matches!(c, 0x01 | 0x02))
            .filter(|&c| u8::try_from(c).is_err() || !table.contains(&(c as u8)));
        for c in others {
            assert_eq!(
                layout.pad(&[c], (0.0, 0.0)),
                PadState::default(),
                "code {c:#x}"
            );
        }
    }

    #[test]
    fn a_key_can_be_rebound() {
        let text = DEFAULT
            .replace("RT = C, Mouse1", "RT = Space")
            .replace("A = Enter", "A = Enter, G");
        let (layout, notes) = Layout::parse(&text);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(layout.pad(&[0x20], (0.0, 0.0)).right_trigger, 1.0);
        assert_eq!(layout.pad(&[0x01], (0.0, 0.0)).right_trigger, 0.0);
        assert_eq!(layout.pad(&[code(b'C')], (0.0, 0.0)), PadState::default());
        assert_eq!(layout.pad(&[code(b'G')], (0.0, 0.0)).buttons, A);
        // An empty right side unbinds.
        let (layout, _) = Layout::parse(&DEFAULT.replace("LT = Z, Mouse2", "LT ="));
        assert_eq!(
            layout.pad(&[code(b'Z'), 0x02], (0.0, 0.0)).left_trigger,
            0.0
        );
        // Walk, bound, halves the left stick.
        let (layout, _) = Layout::parse(&DEFAULT.replace("Walk =", "Walk = LAlt"));
        assert_eq!(layout.pad(&[code(b'W'), 0xA4], (0.0, 0.0)).left_y, 0.5);
    }

    #[test]
    fn bad_lines_are_noted() {
        let (_, notes) = Layout::parse(
            "[foot]\nA = Space, Nope\nZZ = Q\nno equals\n[mouse]\nsensitivity = fast\n\
             [vehicle]\nRT = W\n[options]\nrelease_mouse = Nope\n",
        );
        assert_eq!(notes.len(), 7, "{notes:?}");
        assert!(notes[0].starts_with("line 2:"), "{notes:?}");
        let (_, notes) = Layout::parse("A = Enter\n");
        assert_eq!(notes.len(), 1, "a line before any section: {notes:?}");
    }

    #[test]
    fn a_layout_without_a_release_key_gets_f1() {
        let (layout, notes) =
            Layout::parse(&DEFAULT.replace("release_mouse = F1", "release_mouse ="));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(layout.release_mouse, Some(F1));
        let (layout, _) = Layout::parse("[foot]\nA = Enter\n");
        assert_eq!(layout.release_mouse, Some(F1));
        // Another key is kept; without the hold none is needed.
        let (layout, _) = Layout::parse("[options]\nrelease_mouse = F8\n");
        assert_eq!(layout.release_mouse, key_code("F8"));
        let (layout, _) = Layout::parse("[mouse]\ncapture = false\n");
        assert_eq!(layout.release_mouse, None);
    }

    #[test]
    fn the_mouse_moves_the_stick_past_the_dead_zone_and_stops() {
        let settings = MouseSettings {
            smoothing: Duration::ZERO,
            ..Default::default()
        };
        let mut stick = MouseStick::default();
        let tick = Duration::from_millis(10);
        // 3 counts in 10 ms = 300/s, a quarter of full speed.
        let (x, y) = stick.update(&settings, 3, 0, tick);
        assert!((x - (0.2 + 0.8 * 0.25)).abs() < 1e-4 && y == 0.0, "{x} {y}");
        // Mouse down is stick down; far too fast is fully over.
        let (_, y) = stick.update(&settings, 0, 1000, tick);
        assert!((y + 1.0).abs() < 1e-5, "{y}");
        assert_eq!(stick.update(&settings, 0, 0, tick), (0.0, 0.0));
        // Smoothed, it eases out over a few polls but does stop.
        let mut smooth = MouseStick::default();
        let settings = MouseSettings::default();
        assert!(smooth.update(&settings, 12, 0, tick).0 > 0.2);
        let mut last = 1.0;
        for _ in 0..40 {
            last = smooth.update(&settings, 0, 0, tick).0;
        }
        assert_eq!(last, 0.0);
    }

    #[test]
    fn wheel_notches_become_separate_presses() {
        let mut wheel = Wheel::default();
        let pulse = Duration::from_millis(100);
        let ms = |m: u64| m * 1000;
        assert_eq!(wheel.update(2, ms(0), pulse), Some(WHEEL_UP));
        assert_eq!(wheel.update(0, ms(90), pulse), Some(WHEEL_UP));
        assert_eq!(wheel.update(0, ms(110), pulse), None);
        assert_eq!(wheel.update(0, ms(160), pulse), Some(WHEEL_UP));
        assert_eq!(wheel.update(0, ms(270), pulse), None);
        assert_eq!(wheel.update(0, ms(400), pulse), None);
        assert_eq!(wheel.update(-1, ms(500), pulse), Some(WHEEL_DOWN));
    }

    /// A file only changes what it names: one cut short, emptied or trimmed
    /// to the lines the user changed keeps every other built-in key.
    #[test]
    fn a_file_that_leaves_lines_out_keeps_the_built_in_keys() {
        let (layout, notes) = Layout::parse("");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(layout, Layout::default());
        let (layout, notes) = Layout::parse("[mouse]\nsensitivity = 2.0\n");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(layout.mouse.sensitivity, 2.0);
        assert_eq!(layout.foot, Layout::default().foot);
        let (layout, _) = Layout::parse("[foot]\nRT = Space\n");
        assert_eq!(layout.pad(&[0x20], (0.0, 0.0)).right_trigger, 1.0);
        assert_eq!(layout.pad(&[code(b'C')], (0.0, 0.0)).right_trigger, 0.0);
        assert_eq!(layout.pad(&[0x02], (0.0, 0.0)).left_trigger, 1.0);
        assert_eq!(layout.pad(&[code(b'W')], (0.0, 0.0)).left_y, 1.0);
        // Every prefix of the default file that ends at a line break.
        for (end, _) in DEFAULT.match_indices('\n') {
            let (layout, notes) = Layout::parse(&DEFAULT[..=end]);
            assert!(notes.is_empty(), "{notes:?}");
            assert_eq!(layout.foot, Layout::default().foot, "cut at {end}");
        }
    }

    /// Notes reach the log, and logs reach bug reports: line numbers and
    /// reasons only, never what the file says.
    #[test]
    fn notes_carry_no_text_from_the_file() {
        let (_, notes) = Layout::parse(
            "[foot]\nA = Space, Secret1\nSecret2 = Q\nSecret3\n[Secret4]\n\
             [mouse]\nsensitivity = Secret5\n",
        );
        assert_eq!(notes.len(), 5, "{notes:?}");
        for note in &notes {
            assert!(!note.contains("Secret"), "{note}");
            assert!(note.starts_with("line "), "{note}");
        }
    }

    /// The release key arrives as a key-down message, which a mouse button
    /// or the wheel never is: such a file is not understood.
    #[test]
    fn the_release_key_must_be_a_keyboard_key() {
        for name in [
            "Mouse1",
            "Mouse2",
            "Mouse3",
            "Mouse4",
            "Mouse5",
            "WheelUp",
            "WheelDown",
        ] {
            let text = DEFAULT.replace("release_mouse = F1", &format!("release_mouse = {name}"));
            let (_, notes) = Layout::parse(&text);
            assert_eq!(notes.len(), 1, "{name}: {notes:?}");
        }
        let (layout, notes) = Layout::parse(&DEFAULT.replace("= F1", "= LShift"));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(layout.release_mouse, key_code("LShift"));
    }

    /// Key-down messages carry Shift, Ctrl and Alt without their side: the
    /// scan code (Shift) or the extended-key bit (Ctrl, Alt) tells it.
    #[test]
    fn left_and_right_modifiers_are_told_apart_in_key_messages() {
        let message =
            |scan: isize, extended: bool| (scan << 16) | if extended { 1 << 24 } else { 0 };
        let (shift, ctrl, alt) = (0x10, 0x11, 0x12);
        let cases = [
            ("LShift", shift, message(0x2A, false), true),
            ("LShift", shift, message(0x36, false), false),
            ("RShift", shift, message(0x36, false), true),
            ("RShift", shift, message(0x2A, false), false),
            ("LCtrl", ctrl, message(0x1D, false), true),
            ("LCtrl", ctrl, message(0x1D, true), false),
            ("RCtrl", ctrl, message(0x1D, true), true),
            ("RCtrl", ctrl, message(0x1D, false), false),
            ("LAlt", alt, message(0x38, false), true),
            ("LAlt", alt, message(0x38, true), false),
            ("RAlt", alt, message(0x38, true), true),
            ("RAlt", alt, message(0x38, false), false),
            ("F1", 0x70, message(0x3B, false), true),
            ("F1", 0x71, message(0x3C, false), false),
            ("Q", usize::from(b'Q'), message(0x10, false), true),
            ("LShift", 0xA0, message(0x2A, false), false),
        ];
        for (name, wparam, lparam, want) in cases {
            let code = key_code(name).unwrap();
            assert_eq!(
                is_key_message(code, wparam, lparam),
                want,
                "{name} vs {wparam:#x} {lparam:#x}"
            );
        }
    }

    /// With the system's buttons swapped, the physical right button is the
    /// user's left click (Mouse1).
    #[test]
    fn swapped_mouse_buttons_follow_the_system_setting() {
        assert_eq!(logical_button(0x01, false), 0x01);
        assert_eq!(logical_button(0x02, false), 0x02);
        assert_eq!(logical_button(0x01, true), 0x02);
        assert_eq!(logical_button(0x02, true), 0x01);
        for vk in [0x04, 0x05, 0x06] {
            assert_eq!(logical_button(vk, true), vk);
        }
    }

    #[test]
    fn key_names() {
        assert_eq!(key_code("f12"), Some(0x7B));
        assert_eq!(key_code("q"), Some(Code::from(b'Q')));
        assert_eq!(key_code("lshift"), Some(0xA0));
        assert_eq!(key_code("WheelDown"), Some(WHEEL_DOWN));
        assert_eq!(key_code("F25"), None);
        for name in ["F1", "F24", "Q", "7", "LShift", "Mouse2", "WheelUp"] {
            assert_eq!(key_name(key_code(name).unwrap()), name);
        }
    }
}
