//! FFI bindings to the in-process i2pd bridge (`native/embedded_i2p`).
//!
//! ## What this connects
//!
//! `tri_i2p_start` / `tri_i2p_stop` / `tri_i2p_is_running` are a small
//! `extern "C"` surface over i2pd's `Daemon_Singleton`. The C++ side owns one
//! process-global daemon behind a mutex, refuses a second start with different
//! paths, and never lets a C++ exception cross the boundary.
//!
//! This module is the only place Rust calls into that C++. It exists so the
//! `unsafe` surface is small, auditable and testable rather than spread
//! through the GUI.
//!
//! ## Hazards this module is responsible for
//!
//! - **Path encoding.** i2pd wants C strings. A path containing an interior
//!   NUL cannot be represented; it is rejected rather than silently truncated.
//! - **Error buffers.** The C side writes a NUL-terminated message into a
//!   caller buffer. We always pass a real buffer and always read it back as a
//!   lossy UTF-8 string, so a non-UTF-8 byte from i2pd cannot become a panic.
//! - **Idempotence.** start with the same paths twice, or stop when stopped,
//!   must both succeed — the C side guarantees it, and the tests pin it.
//! - **Not panicking across FFI.** Every call here either succeeds or returns a
//!   `String` error; nothing unwinds into C++.
//!
//! ## Availability
//!
//! Gated on the `embedded-i2p` feature. Without it, nothing is linked and
//! [`bridge_available`] reports false — the wallet falls back to the supervised
//! i2pd child process, which is the default today.

use std::ffi::CString;
use std::path::Path;

/// Size of the error buffer handed to the C side. 512 bytes is far more than
/// any i2pd message needs and keeps the stack cost negligible.
const ERROR_BUF: usize = 512;

#[cfg(feature = "embedded-i2p")]
mod ffi {
    use std::os::raw::{c_char, c_int};

    extern "C" {
        pub fn tri_i2p_start(
            data_dir: *const c_char,
            conf_path: *const c_char,
            error: *mut c_char,
            error_len: usize,
        ) -> c_int;
        pub fn tri_i2p_stop(error: *mut c_char, error_len: usize) -> c_int;
        pub fn tri_i2p_is_running() -> c_int;
    }
}

/// Whether a linked i2pd bridge was compiled into this binary.
///
/// This answers "can we call into an in-process router", which is a different
/// question from "is one running" — see [`is_running`].
pub const fn bridge_available() -> bool {
    cfg!(feature = "embedded-i2p")
}

/// Start the in-process router.
///
/// Returns `Ok(())` when the router is running and pointed at these paths,
/// including when it was already running with exactly these paths (idempotent).
/// Returns `Err(message)` when i2pd refused: different paths already active,
/// empty paths, or an initialisation failure.
#[cfg(feature = "embedded-i2p")]
pub fn start(data_dir: &Path, conf_path: &Path) -> Result<(), String> {
    // Interior NULs cannot cross into C. Better a clear error than a silently
    // truncated path pointing the router at the wrong directory.
    let data = c_path(data_dir)?;
    let conf = c_path(conf_path)?;
    let mut err = vec![0u8; ERROR_BUF];

    let rc = unsafe {
        ffi::tri_i2p_start(
            data.as_ptr(),
            conf.as_ptr(),
            err.as_mut_ptr() as *mut std::os::raw::c_char,
            ERROR_BUF,
        )
    };

    if rc == 0 {
        Ok(())
    } else {
        Err(take_error(&err))
    }
}

/// Start the in-process router (stub: the feature is not compiled in).
#[cfg(not(feature = "embedded-i2p"))]
pub fn start(_data_dir: &Path, _conf_path: &Path) -> Result<(), String> {
    Err("embedded-i2p feature is not enabled in this build".to_string())
}

/// Stop the in-process router.
///
/// Idempotent: stopping when nothing is running succeeds.
#[cfg(feature = "embedded-i2p")]
pub fn stop() -> Result<(), String> {
    let mut err = vec![0u8; ERROR_BUF];
    let rc = unsafe {
        ffi::tri_i2p_stop(err.as_mut_ptr() as *mut std::os::raw::c_char, ERROR_BUF)
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(take_error(&err))
    }
}

/// Stop the in-process router (stub: the feature is not compiled in).
#[cfg(not(feature = "embedded-i2p"))]
pub fn stop() -> Result<(), String> {
    Err("embedded-i2p feature is not enabled in this build".to_string())
}

/// Whether the in-process router is currently running.
#[cfg(feature = "embedded-i2p")]
pub fn is_running() -> bool {
    unsafe { ffi::tri_i2p_is_running() != 0 }
}

/// Whether the in-process router is currently running (stub).
#[cfg(not(feature = "embedded-i2p"))]
pub fn is_running() -> bool {
    false
}

/// Convert a path to a C string, rejecting interior NULs.
#[cfg(feature = "embedded-i2p")]
fn c_path(p: &Path) -> Result<CString, String> {
    use std::os::unix::ffi::OsStrExt;
    // On Unix a path is arbitrary bytes; CString::new reports the interior NUL
    // case for us. On Windows the same logic applies to the UTF-8 rendering.
    #[cfg(unix)]
    let bytes = p.as_os_str().as_bytes().to_vec();
    #[cfg(not(unix))]
    let bytes = p.to_string_lossy().as_bytes().to_vec();

    CString::new(bytes).map_err(|_| {
        format!(
            "path contains an interior NUL and cannot be passed to i2pd: {}",
            p.display()
        )
    })
}

/// Read the NUL-terminated error message the C side wrote.
#[cfg(feature = "embedded-i2p")]
fn take_error(buf: &[u8]) -> String {
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    let msg = String::from_utf8_lossy(&buf[..end]).trim().to_string();
    if msg.is_empty() {
        "embedded I2P failed with no message".to_string()
    } else {
        msg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the feature there is no bridge, and calls fail cleanly rather
    /// than pretending to succeed.
    #[cfg(not(feature = "embedded-i2p"))]
    #[test]
    fn without_feature_calls_fail_cleanly() {
        assert!(!bridge_available());
        assert!(!is_running());
        assert!(start(Path::new("/tmp/x"), Path::new("/tmp/x/i2pd.conf")).is_err());
        assert!(stop().is_err());
    }

    #[cfg(feature = "embedded-i2p")]
    #[test]
    fn with_feature_bridge_reports_availability() {
        assert!(bridge_available());
    }

    /// Stopping when nothing is running is a no-op, and asking whether it is
    /// running is safe before any start. This is the property the wallet's
    /// shutdown path relies on: it can always call stop.
    #[cfg(feature = "embedded-i2p")]
    #[test]
    fn idle_stop_is_idempotent() {
        assert!(!is_running(), "nothing should be running in a fresh process");
        assert!(stop().is_ok(), "idle stop must succeed");
        assert!(stop().is_ok(), "second idle stop must also succeed");
        assert!(!is_running());
    }

    /// An empty path is refused by the C side, and the message comes back as a
    /// readable string rather than a panic or an empty error.
    #[cfg(feature = "embedded-i2p")]
    #[test]
    fn empty_paths_are_rejected_with_a_message() {
        let err = start(Path::new(""), Path::new("")).unwrap_err();
        assert!(!err.is_empty(), "failure must carry a message");
        assert!(!is_running(), "a failed start must not leave a running router");
    }

    /// A path with an interior NUL cannot be sent to C and is rejected here
    /// rather than being silently truncated.
    #[cfg(feature = "embedded-i2p")]
    #[cfg(unix)]
    #[test]
    fn interior_nul_path_is_rejected() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let bad = Path::new(OsStr::from_bytes(b"/tmp/evil\0path"));
        let err = start(bad, Path::new("/tmp/x/i2pd.conf")).unwrap_err();
        assert!(err.contains("NUL"), "expected a NUL explanation, got: {err}");
    }
}
