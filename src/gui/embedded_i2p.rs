//! Process-global ownership rules for the wallet's I2P router.
//!
//! ## What this module is — and is not
//!
//! Triangles reaches I2P through a **supervised i2pd child process**, not a
//! linked-in router. `NodeSupervisor` owns that child: it writes `i2pd.conf`
//! (loopback-only SOCKS 4447, SAM 7656), spawns the binary, tracks the live
//! SOCKS port (`I2pStatus::System` when the user's own i2pd answers, `Bundled`
//! when ours does), and kills it on drop. That is the shipping design and it
//! works today.
//!
//! This module holds two things that were previously conflated:
//!
//! 1. [`EmbeddedI2pLifecycle`] — an ownership guard. i2pd exposes
//!    process-global contexts, so a second initialization with a different
//!    datadir/config is unsafe. The guard makes that invariant explicit,
//!    independently testable, and cheap to consult.
//!
//! 2. [`EmbeddedI2pRuntime`] — the surface an *optional linked* router would
//!    expose. Nothing links a router in-process today, so its honest answer is
//!    "not running", and stopping it is a harmless no-op. It exists so the
//!    `embedded-i2p` feature has a real, compiled anchor rather than a promise
//!    that breaks the build the moment someone enables the flag.
//!
//! If a linked router is ever added, this is the module that grows a real
//! implementation — and the guard in (1) is exactly why that would need care.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartDisposition {
    Started,
    AlreadyRunning,
}

#[derive(Debug, Default)]
pub struct EmbeddedI2pLifecycle {
    active_paths: Option<(PathBuf, PathBuf)>,
}

impl EmbeddedI2pLifecycle {
    pub fn begin(&mut self, data_dir: &Path, conf_path: &Path) -> Result<StartDisposition, String> {
        let requested = (data_dir.to_path_buf(), conf_path.to_path_buf());
        match &self.active_paths {
            Some(active) if active == &requested => Ok(StartDisposition::AlreadyRunning),
            Some(_) => Err(
                "embedded I2P is already running with different paths; stop it before restarting"
                    .into(),
            ),
            None => {
                self.active_paths = Some(requested);
                Ok(StartDisposition::Started)
            }
        }
    }

    /// Returns true only when this call transitioned running -> stopped.
    pub fn finish(&mut self) -> bool {
        self.active_paths.take().is_some()
    }

    pub fn is_running(&self) -> bool {
        self.active_paths.is_some()
    }
}

/// The surface a linked, in-process I2P router exposes.
///
/// Two configurations exist, and the distinction is the whole point of this
/// type:
///
/// - **`embedded-i2p` feature ON.** The C++ bridge in `native/embedded_i2p` is
///   compiled and statically linked (see `build.rs`). The calls below reach
///   i2pd's `Daemon_Singleton` directly through `crate::i2p_bridge`, so the
///   wallet runs the router in its own process — one binary, no side-car.
/// - **feature OFF (default).** Nothing is linked; I2P is reached through the
///   supervised i2pd child process that `NodeSupervisor` owns. `native_is_running`
///   then answers `false` because this process genuinely contains no router,
///   not because the bridge is unfinished.
pub struct EmbeddedI2pRuntime;

impl EmbeddedI2pRuntime {
    /// Whether a linked (in-process) I2P router is running in this process.
    ///
    /// False when the feature is off (no router is linked at all) and false
    /// when it is on but nothing has been started yet.
    pub fn native_is_running() -> bool {
        crate::i2p_bridge::is_running()
    }

    /// Start the linked router.
    ///
    /// Idempotent for identical paths. Errors when the feature is off, when a
    /// router is already running with different paths, or when i2pd refuses to
    /// initialise.
    pub fn start_native(
        data_dir: &std::path::Path,
        conf_path: &std::path::Path,
    ) -> Result<(), String> {
        crate::i2p_bridge::start(data_dir, conf_path)
    }

    /// Stop a linked router.
    ///
    /// Idempotent by construction: stopping when nothing runs succeeds, which
    /// is what lets the wallet's shutdown path call it unconditionally.
    pub fn stop_native() -> Result<(), String> {
        crate::i2p_bridge::stop()
    }
}
