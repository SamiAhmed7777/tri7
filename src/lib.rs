//! tri7-core: modern full-node core for the Triangles chain.
//!
//! Phase 1 goal: byte-exact replay of the legacy chain. Everything in this
//! module mirrors the wire format of triangles_v5 (the 2013-era C++ client)
//! so that the same bytes produce the same hashes and the same chain.

// The embedded node module (and its tests) refer to this crate by its
// published name; make that resolve inside the crate itself.
extern crate self as tri7_core;

pub mod address;
pub mod addrindex;
pub mod balances_build;
pub mod bip38;
pub mod bdb_import;
pub mod blob;
pub mod blkfile;
pub mod blockindex;
pub mod consensus;
pub mod difficulty;
pub mod ens_record;
pub mod ens_resolver;
pub mod ens_reverse;
pub mod events;
pub mod forkchoice;
pub mod gui;
pub mod history;
pub mod i2p_bridge;
pub mod kernel;
pub mod keytool;
pub mod legacy;
pub mod legacy_rows;
#[cfg(feature = "light-wallet")]
pub mod light_wallet;
#[cfg(feature = "light-wallet")]
pub mod lw_verify;
pub mod merkle_proof;
pub mod multisig;
/// Network selection (mainnet default / testnet fixture) — runtime magic
/// and default port, classic parity (main.cpp:3937-3952).
pub mod network;
/// The embedded follow-tip node, welded into the GUI process (single-exe).
pub mod node_embedded;
pub mod onion;
pub mod onion_advertisement;
pub mod onion_recipient;
pub mod p2p;
pub mod peers;
pub mod rawtx;
pub mod psbt;
pub mod replay;
pub mod rpc;
pub mod seed;
pub mod sent_txs;
pub mod shutdown;
pub mod smsg;
pub mod smsg_net;
pub mod spend;
pub mod stake;
pub mod swap;
#[cfg(test)]
mod atomic_swap_timelock_spec;
pub mod sweep;
pub mod sync_progress;
pub mod txpool;
pub mod daemon_updater;
pub mod update_tuf;
pub mod updater;
pub mod wallet;
pub mod wallet_encrypt;
pub mod walletcrypto;

/// Test-only support shared by unit and integration tests (item 45
/// TEST-TMPDIR-LEAK). Integration tests include the same file by `#[path]`;
/// the module therefore only uses `std` and must not grow lib dependencies.
#[cfg(test)]
mod testsupport;

pub use legacy::{Block, Tx, Vin, Vout};
