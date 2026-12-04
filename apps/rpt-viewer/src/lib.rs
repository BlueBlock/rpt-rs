//! Library entry point for `rpt-viewer`, exposing cross-platform viewer state and (on Windows)
//! Win32 dialog/window modules so integration tests and external harnesses can exercise every
//! feature directly.

#[cfg(windows)]
pub mod dialogs;
pub mod state;
#[cfg(windows)]
pub mod win32;
