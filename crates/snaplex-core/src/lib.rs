pub mod action_bar;
pub mod ai;
pub mod capture;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod models;
pub mod ocr;
pub mod selection;
pub mod storage;

pub use models::*;

/// Process-wide mutex serializing Windows GUI tests that mutate foreground/active window focus
/// (e.g. `SetForegroundWindow`, `SetActiveWindow`, `NativeOverlay::show`) so parallel `cargo test`
/// runs never steal activation from each other.
#[cfg(all(test, windows))]
pub(crate) static WIN32_FOCUS_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
