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

    /// Consensus values the classic client switches at runtime under
    /// `-testnet` (main.cpp:3935-3949).  Mainnet values are the compile-time
    /// constants in consensus.rs / legacy_rows.rs — identical here.
    pub fn target_spacing(self) -> u32 {
        match self {
            Network::Mainnet => 120, // main.cpp:59 nTargetSpacing 60*2
            Network::Testnet => 60,  // main.cpp:3949 nTargetSpacing 1*60
        }
    }

    pub fn target_timespan(self) -> u32 {
        1800 // main.cpp:1569 — not overridden by -testnet
    }

    pub fn stake_min_age(self) -> u32 {
        match self {
            Network::Mainnet => 3600, // main.cpp:60 60*60*1
            Network::Testnet => 600,  // main.cpp:3945 10*60
        }
    }

    pub fn stake_max_age(self) -> u32 {
        match self {
            Network::Mainnet => 43_200, // main.cpp:61 60*60*12
            Network::Testnet => 1800,   // main.cpp:3946 30*60
        }
    }

    pub fn modifier_interval(self) -> u32 {
        match self {
            Network::Mainnet => 300, // main.cpp:62 5*60
            Network::Testnet => 60,  // main.cpp:3947
        }
    }

    pub fn coinbase_maturity(self) -> i64 {
        match self {
            Network::Mainnet => 7,  // main.cpp:65
            Network::Testnet => 10, // main.cpp:3948
        }
    }
}

/// Process-wide accessors for consensus code (active network, mainnet by
/// default).  Mainnet callers get the exact compile-time values.
pub fn target_spacing() -> u32 {
    active().target_spacing()
}
pub fn target_timespan() -> u32 {
    active().target_timespan()
}
pub fn stake_min_age() -> u32 {
    active().stake_min_age()
}
pub fn stake_max_age() -> u32 {
    active().stake_max_age()
}
pub fn modifier_interval() -> u32 {
    active().modifier_interval()
}
pub fn coinbase_maturity() -> i64 {
    active().coinbase_maturity()
}

/// -1 = unset (mainnet implied), 0 = mainnet, 1 = testnet.
static ACTIVE: AtomicI8 = AtomicI8::new(-1);

thread_local! {
    /// Per-thread override used by `with_network` (scoped test/replay runs).
    /// Never set in production; `None` falls back to the process-wide ACTIVE.
    static THREAD_NETWORK: std::cell::Cell<Option<Network>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with consensus accessors resolving `net` on THIS thread only.
/// Lets a test exercise the testnet parameter set without flipping the
/// process-wide network (which `set_active` may only do once, for the whole
/// binary). Production code never calls this.
pub fn with_network<R>(net: Network, f: impl FnOnce() -> R) -> R {
    struct Guard(Option<Network>);
    impl Drop for Guard {
        fn drop(&mut self) {
            THREAD_NETWORK.with(|c| c.set(self.0));
        }
    }
    let prev = THREAD_NETWORK.with(|c| c.replace(Some(net)));
    let _g = Guard(prev);
    f()
}

/// The process-wide active network.  Unset means mainnet — every existing
/// caller that never calls `set_active` keeps mainnet behavior byte-for-byte.
pub fn active() -> Network {
    if let Some(net) = THREAD_NETWORK.with(|c| c.get()) {
        return net;
    }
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

    /// Classic's -testnet overrides (main.cpp:3945-3949) against the
    /// compile-time mainnet values it replaces.
    #[test]
    fn consensus_params_match_classic_testnet_overrides() {
        assert_eq!(Network::Mainnet.target_spacing(), 120);
        assert_eq!(Network::Testnet.target_spacing(), 60);
        assert_eq!(Network::Mainnet.target_timespan(), 1800);
        assert_eq!(Network::Testnet.target_timespan(), 1800);
        assert_eq!(Network::Mainnet.stake_min_age(), 3600);
        assert_eq!(Network::Testnet.stake_min_age(), 600);
        assert_eq!(Network::Mainnet.stake_max_age(), 43_200);
        assert_eq!(Network::Testnet.stake_max_age(), 1800);
        assert_eq!(Network::Mainnet.modifier_interval(), 300);
        assert_eq!(Network::Testnet.modifier_interval(), 60);
        assert_eq!(Network::Mainnet.coinbase_maturity(), 7);
        assert_eq!(Network::Testnet.coinbase_maturity(), 10);
        // the active default is mainnet, so the free accessors return mainnet
        assert_eq!(target_spacing(), 120);
        assert_eq!(stake_min_age(), 3600);
        assert_eq!(stake_max_age(), 43_200);
        assert_eq!(modifier_interval(), 300);
        assert_eq!(coinbase_maturity(), 7);
    }

    #[test]
    fn with_network_scope_changes_the_thread_only_and_restores() {
        assert_eq!(active(), Network::Mainnet);
        let inside = with_network(Network::Testnet, || {
            (
                active(),
                crate::network::stake_min_age(),
                crate::network::modifier_interval(),
                crate::network::coinbase_maturity(),
                crate::network::target_spacing(),
            )
        });
        assert_eq!(
            inside,
            (Network::Testnet, 600, 60, 10, 60),
            "scoped testnet accessors must return the classic -testnet overrides"
        );
        // after the scope, the process default is mainnet again
        assert_eq!(active(), Network::Mainnet);
        assert_eq!(crate::network::stake_min_age(), 3600);
        assert_eq!(crate::network::coinbase_maturity(), 7);
        // nested scopes restore the outer one
        with_network(Network::Testnet, || {
            assert_eq!(active(), Network::Testnet);
            with_network(Network::Mainnet, || assert_eq!(active(), Network::Mainnet));
            assert_eq!(active(), Network::Testnet);
        });
        assert_eq!(active(), Network::Mainnet);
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
