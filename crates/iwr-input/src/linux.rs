use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::keymap::{
    dom_code_to_evdev, dom_code_to_x11, segment_text, truncate_text_chars, TextSegment,
    MAX_TYPE_TEXT_CHARS,
};
use crate::linux_uinput::{
    frame_abs_motion, frame_dom_key, frame_mouse_button, frame_rel_motion, frame_wheel_notches,
    UinputBackend, UinputOpenError,
};
use crate::{DisplayBounds, InputBackend, WheelAccumulator};

const CURRENT_TIME: c_ulong = 0;
const YDOTOOL_TIMEOUT: Duration = Duration::from_millis(500);

struct XTestLib {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
    query_pointer: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        *mut c_ulong,
        *mut c_ulong,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
    ) -> c_int,
    warp_pointer: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_ulong,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_int,
        c_int,
    ) -> c_int,
    fake_motion: unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_ulong) -> c_int,
    fake_rel_motion: unsafe extern "C" fn(*mut c_void, c_int, c_int, c_ulong) -> c_int,
    fake_button: unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int,
    fake_key: unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int,
}

// SAFETY: [Category 9 — Send/Sync] `XTestLib` holds immutable function pointers from `libX11`/`libXtst`.
unsafe impl Send for XTestLib {}
// SAFETY: [Category 9 — Send/Sync] Immutable function pointers carry no interior mutability.
unsafe impl Sync for XTestLib {}

fn load_xtst() -> Option<&'static XTestLib> {
    static LIB: OnceLock<Option<XTestLib>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: [Category 8 — FFI] Static NUL-terminated library names passed to `dlopen`.
        let (x11, xtst) = unsafe {
            (
                libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_LAZY),
                libc::dlopen(c"libXtst.so.6".as_ptr(), libc::RTLD_LAZY),
            )
        };
        if x11.is_null() || xtst.is_null() {
            return None;
        }
        macro_rules! sym {
            ($h:expr, $cname:expr, $ty:ty) => {{
                // SAFETY: [Category 8 — FFI] `$h` is non-null from `dlopen` and `$cname` is NUL-terminated.
                let p = unsafe { libc::dlsym($h, $cname.as_ptr()) };
                if p.is_null() {
                    return None;
                }
                // SAFETY: [Category 8 — FFI] `p` is a valid C function symbol matching `$ty`.
                unsafe { core::mem::transmute::<*mut c_void, $ty>(p) }
            }};
        }
        Some(XTestLib {
            open_display: sym!(
                x11,
                c"XOpenDisplay",
                unsafe extern "C" fn(*const c_char) -> *mut c_void
            ),
            close_display: sym!(
                x11,
                c"XCloseDisplay",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            flush: sym!(x11, c"XFlush", unsafe extern "C" fn(*mut c_void) -> c_int),
            default_root_window: sym!(
                x11,
                c"XDefaultRootWindow",
                unsafe extern "C" fn(*mut c_void) -> c_ulong
            ),
            query_pointer: sym!(
                x11,
                c"XQueryPointer",
                unsafe extern "C" fn(
                    *mut c_void,
                    c_ulong,
                    *mut c_ulong,
                    *mut c_ulong,
                    *mut c_int,
                    *mut c_int,
                    *mut c_int,
                    *mut c_int,
                    *mut c_uint,
                ) -> c_int
            ),
            warp_pointer: sym!(
                x11,
                c"XWarpPointer",
                unsafe extern "C" fn(
                    *mut c_void,
                    c_ulong,
                    c_ulong,
                    c_int,
                    c_int,
                    c_uint,
                    c_uint,
                    c_int,
                    c_int,
                ) -> c_int
            ),
            fake_motion: sym!(
                xtst,
                c"XTestFakeMotionEvent",
                unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_ulong) -> c_int
            ),
            fake_rel_motion: sym!(
                xtst,
                c"XTestFakeRelativeMotionEvent",
                unsafe extern "C" fn(*mut c_void, c_int, c_int, c_ulong) -> c_int
            ),
            fake_button: sym!(
                xtst,
                c"XTestFakeButtonEvent",
                unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int
            ),
            fake_key: sym!(
                xtst,
                c"XTestFakeKeyEvent",
                unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int
            ),
        })
    })
    .as_ref()
}

struct XTestConn {
    dpy: *mut c_void,
    root: c_ulong,
}

// SAFETY: [Category 9 — Send] Access to `XTestConn` is serialized by `Mutex<XTestConn>`.
unsafe impl Send for XTestConn {}

impl XTestConn {
    fn try_open() -> Option<Self> {
        std::env::var_os("DISPLAY").filter(|v| !v.is_empty())?;
        let lib = load_xtst()?;
        // SAFETY: [Category 8 — FFI] `XOpenDisplay(NULL)` reads `DISPLAY` and returns `Display*` or NULL.
        let dpy = unsafe { (lib.open_display)(null()) };
        if dpy.is_null() {
            return None;
        }
        // SAFETY: [Category 8 — FFI] Queries default root window on open `dpy`.
        let root = unsafe { (lib.default_root_window)(dpy) };
        Some(Self { dpy, root })
    }
}

impl Drop for XTestConn {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            if let Some(lib) = load_xtst() {
                // SAFETY: [Category 8 — FFI] Closes owned `Display*` connection once.
                unsafe {
                    let _ = (lib.close_display)(self.dpy);
                }
            }
            self.dpy = std::ptr::null_mut();
        }
    }
}

enum LinuxDriver {
    XTest(Mutex<XTestConn>),
    Uinput(UinputBackend),
    Ydotool,
    Noop,
}

pub struct LinuxInputBackend {
    driver: LinuxDriver,
    cursor_pos: Mutex<(i32, i32)>,
    wheel_acc: Mutex<WheelAccumulator>,
}

impl Default for LinuxInputBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn run_ydotool(args: &[&str]) {
    let Ok(mut child) = Command::new("ydotool")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = Instant::now() + YDOTOOL_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                thread::sleep(Duration::from_millis(4));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
}

fn ydotool_click_hex(button: u8, down: bool) -> Option<&'static str> {
    match (button, down) {
        (0, true) => Some("0x40"),
        (0, false) => Some("0x80"),
        (1, true) => Some("0x42"),
        (1, false) => Some("0x82"),
        (2, true) => Some("0x41"),
        (2, false) => Some("0x81"),
        (3, true) => Some("0x43"),
        (3, false) => Some("0x83"),
        (4, true) => Some("0x44"),
        (4, false) => Some("0x84"),
        _ => None,
    }
}

impl LinuxInputBackend {
    pub fn new() -> Self {
        let pref = std::env::var("IWR_LINUX_INPUT")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let wayland_active = std::env::var("WAYLAND_DISPLAY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);

        let driver = if pref == "uinput" {
            match UinputBackend::open() {
                Ok(u) => LinuxDriver::Uinput(u),
                Err(UinputOpenError::PermissionDenied) => LinuxDriver::Ydotool,
                Err(UinputOpenError::Unavailable(_)) => XTestConn::try_open()
                    .map(|c| LinuxDriver::XTest(Mutex::new(c)))
                    .unwrap_or(LinuxDriver::Ydotool),
            }
        } else if pref == "ydotool" {
            LinuxDriver::Ydotool
        } else if let Some(conn) = XTestConn::try_open() {
            LinuxDriver::XTest(Mutex::new(conn))
        } else {
            match UinputBackend::open() {
                Ok(u) => LinuxDriver::Uinput(u),
                Err(UinputOpenError::PermissionDenied) => LinuxDriver::Ydotool,
                Err(UinputOpenError::Unavailable(_)) => {
                    if wayland_active {
                        LinuxDriver::Ydotool
                    } else {
                        LinuxDriver::Noop
                    }
                }
            }
        };

        Self {
            driver,
            cursor_pos: Mutex::new((0, 0)),
            wheel_acc: Mutex::new(WheelAccumulator::new()),
        }
    }

    fn with_xtest<F: FnOnce(&XTestLib, *mut c_void, c_ulong)>(&self, conn_mtx: &Mutex<XTestConn>, f: F) {
        let Some(lib) = load_xtst() else {
            return;
        };
        let guard = conn_mtx.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.dpy.is_null() {
            f(lib, guard.dpy, guard.root);
            // SAFETY: [Category 8 — FFI] Flushes queued XTest requests on locked `guard.dpy`.
            unsafe {
                let _ = (lib.flush)(guard.dpy);
            }
        }
    }
}

impl InputBackend for LinuxInputBackend {
    fn move_abs(&self, x: i32, y: i32, virtual_bounds: DisplayBounds) {
        *self.cursor_pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y);
        match &self.driver {
            LinuxDriver::XTest(mtx) => {
                self.with_xtest(mtx, |lib, dpy, _root| {
                    // SAFETY: [Category 8 — FFI] Injects root-relative motion event on locked `dpy`.
                    unsafe {
                        let _ = (lib.fake_motion)(dpy, -1, x, y, CURRENT_TIME);
                    }
                });
            }
            LinuxDriver::Uinput(u) => u.emit(&frame_abs_motion(x, y, virtual_bounds)),
            LinuxDriver::Ydotool => {
                let (xs, ys) = (x.to_string(), y.to_string());
                run_ydotool(&["mousemove", "--absolute", "-x", &xs, "-y", &ys]);
            }
            LinuxDriver::Noop => {}
        }
    }

    fn move_rel(&self, dx: i32, dy: i32) {
        {
            let mut pos = self.cursor_pos.lock().unwrap_or_else(|e| e.into_inner());
            pos.0 = pos.0.saturating_add(dx);
            pos.1 = pos.1.saturating_add(dy);
        }
        match &self.driver {
            LinuxDriver::XTest(mtx) => {
                self.with_xtest(mtx, |lib, dpy, _root| {
                    // SAFETY: [Category 8 — FFI] Injects relative pointer delta on locked `dpy`.
                    unsafe {
                        let _ = (lib.fake_rel_motion)(dpy, dx, dy, CURRENT_TIME);
                    }
                });
            }
            LinuxDriver::Uinput(u) => u.emit(&frame_rel_motion(dx, dy)),
            LinuxDriver::Ydotool => {
                let (dxs, dys) = (dx.to_string(), dy.to_string());
                run_ydotool(&["mousemove", "-x", &dxs, "-y", &dys]);
            }
            LinuxDriver::Noop => {}
        }
    }

    fn move_rel_clamped(
        &self,
        dx: i32,
        dy: i32,
        clamp_bounds: Option<DisplayBounds>,
        virtual_bounds: DisplayBounds,
    ) {
        let Some(cb) = clamp_bounds.filter(|b| b.width > 0 && b.height > 0) else {
            self.move_rel(dx, dy);
            return;
        };
        match &self.driver {
            LinuxDriver::XTest(mtx) => {
                let mut warped = false;
                self.with_xtest(mtx, |lib, dpy, root| {
                    let (mut root_ret, mut child_ret) = (0 as c_ulong, 0 as c_ulong);
                    let (mut rx, mut ry, mut wx, mut wy) = (0, 0, 0, 0);
                    let mut mask: c_uint = 0;
                    // SAFETY: [Category 8 — FFI] All out-pointers are valid aligned stack locals on locked `dpy`.
                    let ok = unsafe {
                        (lib.query_pointer)(
                            dpy, root, &mut root_ret, &mut child_ret, &mut rx, &mut ry, &mut wx,
                            &mut wy, &mut mask,
                        )
                    };
                    if ok != 0 {
                        let (nx, ny) = crate::clamp_relative_step(rx, ry, dx, dy, cb);
                        // SAFETY: [Category 8 — FFI] Warps root cursor within clamped bounds on locked `dpy`.
                        unsafe {
                            let _ = (lib.warp_pointer)(dpy, 0, root, 0, 0, 0, 0, nx, ny);
                        }
                        warped = true;
                    }
                });
                if !warped {
                    self.move_rel(dx, dy);
                }
            }
            LinuxDriver::Uinput(_) | LinuxDriver::Ydotool => {
                if virtual_bounds.width > 0 && virtual_bounds.height > 0 {
                    let (cur_x, cur_y) = *self.cursor_pos.lock().unwrap_or_else(|e| e.into_inner());
                    let (nx, ny) = crate::clamp_relative_step(cur_x, cur_y, dx, dy, cb);
                    self.move_abs(nx, ny, virtual_bounds);
                } else {
                    self.move_rel(dx, dy);
                }
            }
            LinuxDriver::Noop => {}
        }
    }

    fn mouse_button(&self, button: u8, down: bool) {
        match &self.driver {
            LinuxDriver::XTest(mtx) => {
                let xbtn: c_uint = match button {
                    0 => 1,
                    1 => 2,
                    2 => 3,
                    3 => 8,
                    4 => 9,
                    _ => return,
                };
                self.with_xtest(mtx, |lib, dpy, _root| {
                    // SAFETY: [Category 8 — FFI] Injects XTest button press/release on locked `dpy`.
                    unsafe {
                        let _ = (lib.fake_button)(dpy, xbtn, c_int::from(down), CURRENT_TIME);
                    }
                });
            }
            LinuxDriver::Uinput(u) => {
                if let Some(ev) = frame_mouse_button(button, down) {
                    u.emit(&ev);
                }
            }
            LinuxDriver::Ydotool => {
                if let Some(hex) = ydotool_click_hex(button, down) {
                    run_ydotool(&["click", hex]);
                }
            }
            LinuxDriver::Noop => {}
        }
    }

    fn wheel(&self, dx: i32, dy: i32) {
        let (nx, ny) = self
            .wheel_acc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .accumulate_notches(dx, dy);
        let v_notches = ny.clamp(-100, 100);
        let h_notches = nx.clamp(-100, 100);
        if v_notches == 0 && h_notches == 0 {
            return;
        }
        match &self.driver {
            LinuxDriver::XTest(mtx) => {
                self.with_xtest(mtx, |lib, dpy, _root| {
                    let v_btn = if v_notches > 0 { 4 } else { 5 };
                    for _ in 0..v_notches.unsigned_abs() {
                        // SAFETY: [Category 8 — FFI] Emits vertical wheel button click on locked `dpy`.
                        unsafe {
                            let _ = (lib.fake_button)(dpy, v_btn, 1, CURRENT_TIME);
                            let _ = (lib.fake_button)(dpy, v_btn, 0, CURRENT_TIME);
                        }
                    }
                    let h_btn = if h_notches > 0 { 7 } else { 6 };
                    for _ in 0..h_notches.unsigned_abs() {
                        // SAFETY: [Category 8 — FFI] Emits horizontal wheel button click on locked `dpy`.
                        unsafe {
                            let _ = (lib.fake_button)(dpy, h_btn, 1, CURRENT_TIME);
                            let _ = (lib.fake_button)(dpy, h_btn, 0, CURRENT_TIME);
                        }
                    }
                });
            }
            LinuxDriver::Uinput(u) => {
                let evs = frame_wheel_notches(h_notches, v_notches);
                u.emit(&evs);
            }
            LinuxDriver::Ydotool => {
                let (hs, vs) = (h_notches.to_string(), v_notches.to_string());
                run_ydotool(&["mousemove", "--wheel", "-x", &hs, "-y", &vs]);
            }
            LinuxDriver::Noop => {}
        }
    }

    fn key(&self, code: &str, down: bool) {
        match &self.driver {
            LinuxDriver::XTest(mtx) => {
                let Some(keycode) = dom_code_to_x11(code) else {
                    return;
                };
                self.with_xtest(mtx, |lib, dpy, _root| {
                    // SAFETY: [Category 8 — FFI] Injects X11 keycode press/release on locked `dpy`.
                    unsafe {
                        let _ = (lib.fake_key)(
                            dpy,
                            c_uint::from(keycode),
                            c_int::from(down),
                            CURRENT_TIME,
                        );
                    }
                });
            }
            LinuxDriver::Uinput(u) => {
                if let Some(ev) = frame_dom_key(code, down) {
                    u.emit(&ev);
                }
            }
            LinuxDriver::Ydotool => {
                if let Some(evdev) = dom_code_to_evdev(code) {
                    let arg = format!("{evdev}:{}", u8::from(down));
                    run_ydotool(&["key", &arg]);
                }
            }
            LinuxDriver::Noop => {}
        }
    }

    fn type_text(&self, text: &str) {
        let capped = truncate_text_chars(text, MAX_TYPE_TEXT_CHARS);
        for seg in segment_text(capped) {
            match seg {
                TextSegment::Key(code) => {
                    self.key(code, true);
                    self.key(code, false);
                }
                TextSegment::Text(run) => {
                    for ch in run.chars() {
                        if let Some((code, shift)) = ascii_char_to_dom_code(ch) {
                            if shift {
                                self.key("ShiftLeft", true);
                            }
                            self.key(code, true);
                            self.key(code, false);
                            if shift {
                                self.key("ShiftLeft", false);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn ascii_char_to_dom_code(ch: char) -> Option<(&'static str, bool)> {
    let pair = match ch {
        'a'..='z' => (ascii_letter_to_dom_code(ch), false),
        'A'..='Z' => (ascii_letter_to_dom_code(ch.to_ascii_lowercase()), true),
        '0' => ("Digit0", false),
        '1' => ("Digit1", false),
        '2' => ("Digit2", false),
        '3' => ("Digit3", false),
        '4' => ("Digit4", false),
        '5' => ("Digit5", false),
        '6' => ("Digit6", false),
        '7' => ("Digit7", false),
        '8' => ("Digit8", false),
        '9' => ("Digit9", false),
        ' ' => ("Space", false),
        '-' => ("Minus", false),
        '=' => ("Equal", false),
        '.' => ("Period", false),
        ',' => ("Comma", false),
        '/' => ("Slash", false),
        ';' => ("Semicolon", false),
        '\'' => ("Quote", false),
        '`' => ("Backquote", false),
        '[' => ("BracketLeft", false),
        ']' => ("BracketRight", false),
        '\\' => ("Backslash", false),
        '!' => ("Digit1", true),
        '@' => ("Digit2", true),
        '#' => ("Digit3", true),
        '$' => ("Digit4", true),
        '%' => ("Digit5", true),
        '^' => ("Digit6", true),
        '&' => ("Digit7", true),
        '*' => ("Digit8", true),
        '(' => ("Digit9", true),
        ')' => ("Digit0", true),
        '_' => ("Minus", true),
        '+' => ("Equal", true),
        '{' => ("BracketLeft", true),
        '}' => ("BracketRight", true),
        '|' => ("Backslash", true),
        ':' => ("Semicolon", true),
        '"' => ("Quote", true),
        '<' => ("Comma", true),
        '>' => ("Period", true),
        '?' => ("Slash", true),
        '~' => ("Backquote", true),
        _ => return None,
    };
    Some(pair)
}

fn ascii_letter_to_dom_code(ch: char) -> &'static str {
    match ch {
        'a' => "KeyA",
        'b' => "KeyB",
        'c' => "KeyC",
        'd' => "KeyD",
        'e' => "KeyE",
        'f' => "KeyF",
        'g' => "KeyG",
        'h' => "KeyH",
        'i' => "KeyI",
        'j' => "KeyJ",
        'k' => "KeyK",
        'l' => "KeyL",
        'm' => "KeyM",
        'n' => "KeyN",
        'o' => "KeyO",
        'p' => "KeyP",
        'q' => "KeyQ",
        'r' => "KeyR",
        's' => "KeyS",
        't' => "KeyT",
        'u' => "KeyU",
        'v' => "KeyV",
        'w' => "KeyW",
        'x' => "KeyX",
        'y' => "KeyY",
        'z' => "KeyZ",
        _ => "KeyA",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_char_to_dom_code_maps_shifted_symbols_and_case() {
        assert_eq!(ascii_char_to_dom_code('!'), Some(("Digit1", true)));
        assert_eq!(ascii_char_to_dom_code('~'), Some(("Backquote", true)));
        assert_eq!(ascii_char_to_dom_code('A'), Some(("KeyA", true)));
        assert_eq!(ascii_char_to_dom_code('a'), Some(("KeyA", false)));
        assert_eq!(ascii_char_to_dom_code('`'), Some(("Backquote", false)));
        assert_eq!(ascii_char_to_dom_code('中'), None);
        assert_eq!(ydotool_click_hex(0, true), Some("0x40"));
        assert_eq!(ydotool_click_hex(0, false), Some("0x80"));
        assert_eq!(ydotool_click_hex(2, true), Some("0x41"));
        assert_eq!(ydotool_click_hex(9, true), None);
    }
}
