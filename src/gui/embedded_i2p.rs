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

/// The surface an in-process (linked) I2P router would expose.
///
/// No router is linked today: I2P is the supervised i2pd child owned by
/// `NodeSupervisor`. Every method here therefore reports the absence honestly
/// instead of implying a router exists. Keeping the surface compiled is what
/// lets `--features embedded-i2p` build and lets a future linked router be
/// added behind the same names.
pub struct EmbeddedI2pRuntime;

impl EmbeddedI2pRuntime {
    /// Whether a linked (in-process) I2P router is running in this process.
    ///
    /// Always `false` in the current design: I2P runs as a child process, so a
    /// linked router is never present. This is not a "not yet wired" stub —
    /// it is the accurate answer for a process that links no router.
    pub fn native_is_running() -> bool {
        false
    }

    /// Stop a linked router. A no-op that always succeeds, because there is
    /// never one running to stop.
    ///
    /// Idempotent by construction: calling it twice is indistinguishable from
    /// calling it once, which is the property the regression test pins.
    pub fn stop_native() -> Result<(), String> {
        Ok(())
    }
}
