//! The OS-neutral part of the Freefall desktop app (Tauri shell in `../shell`).
//!
//! - [`brain`]: starts the bundled or venv brain on loopback when nothing
//!   answers, stops it on quit.
//! - [`bridge`]: runs the existing `freefall-client-core` session against the
//!   brain with the OS backend for this platform (or the fakes).
//! - [`keys`]: provider keys in the OS credential store, handed to the brain
//!   only as environment.
//! - [`memory`]: recent tasks and stated preferences, for the model the user chose.
//! - [`log`]: a small log for problem reports, without anything the user typed or asked.
//! - [`overlay`]: the companion overlay and confirm pill model.
//! - [`stop`]: Stop, wherever it is pressed.
//! - [`i18n`]: Dutch and English strings.

pub mod audio;
pub mod autostart;
pub mod brain;
pub mod brain_cli;
pub mod bridge;
pub mod chatgpt;
pub mod history;
pub mod hotkey;
pub mod i18n;
pub mod keys;
pub mod log;
pub mod memory;
pub mod mic;
pub mod mic_check;
pub mod models;
pub mod onboarding;
pub mod os;
pub mod overlay;
pub mod owner;
pub mod permissions;
pub mod ready;
pub mod settings;
pub mod speech;
pub mod stop;
pub mod voice;

pub use freefall_client_core as client_core;
