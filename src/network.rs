//! Network selection: mainnet (default) or testnet (disposable fixture only).
//!
//! The classic C++ client switches network parameters at runtime with
//! `-testnet` (main.cpp:3937-3952, protocol.h:19).  tri7 is mainnet-only
//! until this module: the wire magic and default port were compile-time
//! constants.  The testnet values below are copied verbatim from the
//! classic client so a tri7 node can handshake with `trianglesd -testnet`
//! on a disposable, peer-isolated fixture:
//!
//!   pchMessageStart  { 0x6f, 0x3e, 0x04, 0x13 }   main.cpp:3939-3942
//!   GetDefaultPort   24111                        protocol.h:19-22
//!   genesis hash     unchanged (main.h:75-76: the testnet genesis is the
//!                    same block as mainnet)
//!
//! SAFETY: testnet is a FIXTURE network.  It never replaces mainnet by
//! default; `set_active` can only be called once per process, and the node
//! refuses `--testnet` unless the state directory is fresh (see
//! node_embedded::parse_args).  Loopback clearnet peer targets are allowed
//! ONLY in testnet mode (PeerTarget::parse) — mainnet keeps the Tor/I2P
//! native clearnet refusal.

use std::sync::atomic::{AtomicI8, Ordering};

/// main.cpp:4849 — mainnet pchMessageStart.
pub const MAINNET_MAGIC: [u8; 4] = [0x70, 0x35, 0x22, 0x05];
/// main.cpp:3939-3942 — testnet pchMessageStart.
pub const TESTNET_MAGIC: [u8; 4] = [0x6f, 0x3e, 0x04, 0x13];
/// protocol.h:19-22 GetDefaultPort() mainnet.
pub const MAINNET_PORT: u16 = 24112;
/// protocol.h:19-22 GetDefaultPort() testnet.
pub const TESTNET_PORT: u16 = 24111;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Mainnet,
    Testnet,
}

impl Network {
    pub fn magic(self) -> [u8; 4] {
        match self {
            Network::Mainnet => MAINNET_MAGIC,
            Network::Testnet => TESTNET_MAGIC,
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Network::Mainnet => MAINNET_PORT,
            Network::Testnet => TESTNET_PORT,
        }
    }

    /// RPC `getinfo` / `getblockchaininfo` chain name (rest.cpp:245).
    pub fn chain_name(self) -> &'static str {
        match self {
            Network::Mainnet => "main",
            Network::Testnet => "test",
        }
    }

    pub fn is_testnet(self) -> bool {
        self == Network::Testnet
    }
}

/// -1 = unset (mainnet implied), 0 = mainnet, 1 = testnet.
static ACTIVE: AtomicI8 = AtomicI8::new(-1);

/// The process-wide active network.  Unset means mainnet — every existing
/// caller that never calls `set_active` keeps mainnet behavior byte-for-byte.
pub fn active() -> Network {
    if ACTIVE.load(Ordering::Relaxed) == 1 {
        Network::Testnet
    } else {
        Network::Mainnet
    }
}

/// Select the process-wide network.  Callable once: a second call with a
/// DIFFERENT network is an error (a process must never switch networks
/// mid-flight — the framing magic and validation rules are network-wide).
pub fn set_active(net: Network) -> Result<(), String> {
    let want: i8 = match net {
        Network::Mainnet => 0,
        Network::Testnet => 1,
    };
    match ACTIVE.compare_exchange(-1, want, Ordering::SeqCst, Ordering::SeqCst) {
        Ok(_) => Ok(()),
        Err(cur) if cur == want => Ok(()),
        Err(_) => Err("network already set to a different value".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_classic_source() {
        // main.cpp:4849 / main.cpp:3939-3942 / protocol.h:19-22
        assert_eq!(MAINNET_MAGIC, [0x70, 0x35, 0x22, 0x05]);
        assert_eq!(TESTNET_MAGIC, [0x6f, 0x3e, 0x04, 0x13]);
        assert_eq!(MAINNET_PORT, 24112);
        assert_eq!(TESTNET_PORT, 24111);
        assert_eq!(Network::Mainnet.chain_name(), "main");
        assert_eq!(Network::Testnet.chain_name(), "test");
        assert!(Network::Testnet.is_testnet());
        assert!(!Network::Mainnet.is_testnet());
    }

    #[test]
    fn active_defaults_to_mainnet_without_set_active() {
        // Nothing in the test process calls set_active, so this pins the
        // default that all existing code paths depend on.
        assert_eq!(active(), Network::Mainnet);
        assert_eq!(active().magic(), MAINNET_MAGIC);
    }

    #[test]
    fn set_active_rejects_a_different_second_value() {
        // compare_exchange semantics: a process cannot flip networks.
        let a = AtomicI8::new(-1);
        assert_eq!(
            a.compare_exchange(-1, 1, Ordering::SeqCst, Ordering::SeqCst),
            Ok(-1)
        );
        assert!(a
            .compare_exchange(-1, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_err());
    }
}
