use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use iwr_protocol::CLIPBOARD_IMAGE_MAX_BYTES;

use super::{truncate_utf8, validate_png_bytes, MAX_CLIPBOARD_TEXT_BYTES};
#[cfg(target_os = "linux")]
use super::{ClipboardBackend, DecodedClipboardImage};

pub(crate) const LINUX_CLIPBOARD_TIMEOUT: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CmdSpec<'a> {
    pub program: &'a str,
    pub args: &'a [&'a str],
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CmdReadOutcome {
    Ok(Vec<u8>),
    EmptyOrUnsupportedMime,
    MissingBinary,
    UnavailableOrTimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CmdWriteOutcome {
    Ok,
    MissingBinary,
    FailedOrTimedOut,
}

pub(crate) fn is_display_connection_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    ["can't open display", "cannot open display", "failed to connect", "unable to connect"]
        .iter()
        .any(|pat| lower.contains(pat))
}

pub(crate) fn decode_capped_clipboard_text(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    truncate_utf8(&text, MAX_CLIPBOARD_TEXT_BYTES).to_string()
}

pub(crate) fn decode_validated_clipboard_png(raw: Vec<u8>) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() > CLIPBOARD_IMAGE_MAX_BYTES {
        return None;
    }
    validate_png_bytes(&raw)?;
    Some(raw)
}

pub(crate) fn text_read_plan(wayland: bool, x11: bool) -> Vec<CmdSpec<'static>> {
    let mut plan = Vec::with_capacity(3);
    if wayland { plan.push(CmdSpec { program: "wl-paste", args: &["--no-newline"] }); }
    if x11 {
        plan.push(CmdSpec { program: "xclip", args: &["-o", "-selection", "clipboard"] });
        plan.push(CmdSpec { program: "xsel", args: &["--clipboard", "--output"] });
    }
    plan
}

pub(crate) fn text_write_plan(wayland: bool, x11: bool) -> Vec<CmdSpec<'static>> {
    let mut plan = Vec::with_capacity(3);
    if wayland { plan.push(CmdSpec { program: "wl-copy", args: &[] }); }
    if x11 {
        plan.push(CmdSpec { program: "xclip", args: &["-i", "-selection", "clipboard"] });
        plan.push(CmdSpec { program: "xsel", args: &["--clipboard", "--input"] });
    }
    plan
}

pub(crate) fn png_read_plan(wayland: bool, x11: bool) -> Vec<CmdSpec<'static>> {
    let mut plan = Vec::with_capacity(2);
    if wayland { plan.push(CmdSpec { program: "wl-paste", args: &["--type", "image/png"] }); }
    if x11 { plan.push(CmdSpec { program: "xclip", args: &["-o", "-selection", "clipboard", "-t", "image/png"] }); }
    plan
}

pub(crate) fn png_write_plan(wayland: bool, x11: bool) -> Vec<CmdSpec<'static>> {
    let mut plan = Vec::with_capacity(2);
    if wayland { plan.push(CmdSpec { program: "wl-copy", args: &["--type", "image/png"] }); }
    if x11 { plan.push(CmdSpec { program: "xclip", args: &["-i", "-selection", "clipboard", "-t", "image/png"] }); }
    plan
}

fn wait_bounded(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(6)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub(crate) fn run_read_cmd(spec: CmdSpec<'_>, max_bytes: usize, timeout: Duration) -> CmdReadOutcome {
    let mut child = match Command::new(spec.program)
        .args(spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return CmdReadOutcome::MissingBinary,
        Err(_) => return CmdReadOutcome::UnavailableOrTimedOut,
    };

    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return CmdReadOutcome::UnavailableOrTimedOut;
    };
    let out_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take((max_bytes + 1) as u64).read_to_end(&mut buf);
        buf
    });
    let err_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stderr).take(512).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });

    let Some(status) = wait_bounded(&mut child, timeout) else {
        let _ = out_reader.join();
        let _ = err_reader.join();
        return CmdReadOutcome::UnavailableOrTimedOut;
    };
    let Ok(bytes) = out_reader.join() else { return CmdReadOutcome::UnavailableOrTimedOut };
    let err_msg = err_reader.join().unwrap_or_default();
    if status.success() {
        CmdReadOutcome::Ok(bytes)
    } else if is_display_connection_error(&err_msg) {
        CmdReadOutcome::UnavailableOrTimedOut
    } else {
        CmdReadOutcome::EmptyOrUnsupportedMime
    }
}

pub(crate) fn run_write_cmd(spec: CmdSpec<'_>, payload: &[u8], timeout: Duration) -> CmdWriteOutcome {
    let mut child = match Command::new(spec.program)
        .args(spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return CmdWriteOutcome::MissingBinary,
        Err(_) => return CmdWriteOutcome::FailedOrTimedOut,
    };
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return CmdWriteOutcome::FailedOrTimedOut;
    };
    let data = payload.to_vec();
    let writer = thread::spawn(move || stdin.write_all(&data));
    let Some(status) = wait_bounded(&mut child, timeout) else {
        let _ = writer.join();
        return CmdWriteOutcome::FailedOrTimedOut;
    };
    match writer.join() {
        Ok(Ok(())) if status.success() => CmdWriteOutcome::Ok,
        _ => CmdWriteOutcome::FailedOrTimedOut,
    }
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct LinuxClipboardBackend;

#[cfg(target_os = "linux")]
impl LinuxClipboardBackend {
    pub const fn new() -> Self { Self }
    fn session_flags() -> (bool, bool) {
        let wl = std::env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.trim().is_empty());
        let x11 = std::env::var("DISPLAY").is_ok_and(|v| !v.trim().is_empty());
        (wl, x11)
    }
}

#[cfg(target_os = "linux")]
impl ClipboardBackend for LinuxClipboardBackend {
    fn try_read_text(&self) -> Option<String> {
        let (wl, x11) = Self::session_flags();
        for spec in text_read_plan(wl, x11) {
            match run_read_cmd(spec, MAX_CLIPBOARD_TEXT_BYTES + 4, LINUX_CLIPBOARD_TIMEOUT) {
                CmdReadOutcome::Ok(bytes) => return Some(decode_capped_clipboard_text(&bytes)),
                CmdReadOutcome::EmptyOrUnsupportedMime => return Some(String::new()),
                CmdReadOutcome::MissingBinary | CmdReadOutcome::UnavailableOrTimedOut => continue,
            }
        }
        None
    }

    fn write_text(&self, text: &str) -> bool {
        let capped = truncate_utf8(text, MAX_CLIPBOARD_TEXT_BYTES);
        let (wl, x11) = Self::session_flags();
        text_write_plan(wl, x11)
            .into_iter()
            .any(|spec| run_write_cmd(spec, capped.as_bytes(), LINUX_CLIPBOARD_TIMEOUT) == CmdWriteOutcome::Ok)
    }

    fn write_image(&self, img: &DecodedClipboardImage) -> bool {
        if validate_png_bytes(&img.png_bytes).is_none() { return false; }
        let (wl, x11) = Self::session_flags();
        png_write_plan(wl, x11)
            .into_iter()
            .any(|spec| run_write_cmd(spec, &img.png_bytes, LINUX_CLIPBOARD_TIMEOUT) == CmdWriteOutcome::Ok)
    }

    fn try_read_image_png(&self) -> Option<Vec<u8>> {
        let (wl, x11) = Self::session_flags();
        for spec in png_read_plan(wl, x11) {
            match run_read_cmd(spec, CLIPBOARD_IMAGE_MAX_BYTES, LINUX_CLIPBOARD_TIMEOUT) {
                CmdReadOutcome::Ok(bytes) => return decode_validated_clipboard_png(bytes),
                CmdReadOutcome::EmptyOrUnsupportedMime => return None,
                CmdReadOutcome::MissingBinary | CmdReadOutcome::UnavailableOrTimedOut => continue,
            }
        }
        None
    }
}
