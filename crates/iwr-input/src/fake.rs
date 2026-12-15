use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use iwr_protocol::SpecialAction;
use serde::{Deserialize, Serialize};

use crate::{DisplayBounds, InputBackend, PenSample};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum RecordedInputOp {
    #[serde(rename_all = "camelCase")]
    MoveAbs {
        x: i32,
        y: i32,
        virtual_bounds: DisplayBounds,
    },
    MoveRel {
        dx: i32,
        dy: i32,
    },
    MouseButton {
        button: u8,
        down: bool,
    },
    Wheel {
        dx: i32,
        dy: i32,
    },
    Key {
        code: String,
        down: bool,
    },
    TypeText {
        text: String,
    },
    Special {
        action: SpecialAction,
    },
    #[serde(rename_all = "camelCase")]
    Pen {
        sample: PenSample,
        display: DisplayBounds,
        virtual_bounds: DisplayBounds,
    },
}

pub struct FakeInputBackend {
    ops: Mutex<Vec<RecordedInputOp>>,
    log_path: Option<PathBuf>,
}

impl Default for FakeInputBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeInputBackend {
    pub fn new() -> Self {
        let env_path = std::env::var_os("IWR_FAKE_INPUT_LOG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self::with_log_path(env_path)
    }

    pub fn with_log_path(log_path: Option<PathBuf>) -> Self {
        Self {
            ops: Mutex::new(Vec::new()),
            log_path,
        }
    }

    pub fn ops(&self) -> Vec<RecordedInputOp> {
        self.ops.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn clear(&self) {
        self.ops.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    fn record(&self, op: RecordedInputOp) {
        let mut guard = self.ops.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref path) = self.log_path {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            if let Ok(line) = serde_json::to_string(&op) {
                if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                    let _ = writeln!(file, "{line}");
                }
            }
        }
        guard.push(op);
    }
}

impl InputBackend for FakeInputBackend {
    fn move_abs(&self, x: i32, y: i32, virtual_bounds: DisplayBounds) {
        self.record(RecordedInputOp::MoveAbs {
            x,
            y,
            virtual_bounds,
        });
    }

    fn move_rel(&self, dx: i32, dy: i32) {
        self.record(RecordedInputOp::MoveRel { dx, dy });
    }

    fn mouse_button(&self, button: u8, down: bool) {
        self.record(RecordedInputOp::MouseButton { button, down });
    }

    fn wheel(&self, dx: i32, dy: i32) {
        self.record(RecordedInputOp::Wheel { dx, dy });
    }

    fn key(&self, code: &str, down: bool) {
        self.record(RecordedInputOp::Key {
            code: code.to_string(),
            down,
        });
    }

    fn type_text(&self, text: &str) {
        self.record(RecordedInputOp::TypeText {
            text: text.to_string(),
        });
    }

    fn special(&self, action: SpecialAction) {
        self.record(RecordedInputOp::Special { action });
    }

    fn pen_event(&self, sample: PenSample, display: DisplayBounds, virtual_bounds: DisplayBounds) {
        self.record(RecordedInputOp::Pen {
            sample,
            display,
            virtual_bounds,
        });
    }
}
