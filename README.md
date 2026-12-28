# tri7 — Cryptographic Triangles (TRI) modern client + GUI wallet

> **Build it yourself:** no pre-built binary is required. See
> **[BUILDING.md](BUILDING.md)** for step-by-step instructions per platform
> (clone -> install Rust -> one build command). Everything needed is in this
> repository.

**Project home:** <https://cryptographic-triangles.org>

A from-scratch Rust reimplementation of the Triangles full-node client:
bit-exact chain replay, PoS staking, native JSON-RPC, P2P (clearnet/Tor/I2P),
secure messaging (smsg), and a desktop GUI wallet carrying the original
Triangles identity.

## Repository layout

```
src/             core library (consensus, wallet, spend, stake, smsg, rpc, blockindex)
src/bin/         binaries: follow_tip (tri7d daemon), tri7_wallet_gui, balances, stake_mint, ...
src/gui/         GUI wallet (egui) — gated behind the `gui` cargo feature
tests/           integration test suites
docs/            specs (wallet format, PoS consensus)
deploy/          systemd units + installers (DNS2, samihost variants)
vendor/          vendored C hash implementations (Hash9 sphlib)
```

## Quick start (build from source)

```bash
git clone https://github.com/SamiAhmed7777/tri7.git
cd tri7
cargo build --release --features gui --bins
```

That is the whole build. Full platform notes, Windows toolchain setup,
cross-compiling and troubleshooting: **[BUILDING.md](BUILDING.md)**.

## Prerequisites (all platforms)

- **Rust** 1.75+ — install via [rustup](https://rustup.rs):
  - Linux/macOS: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`
  - Windows: run `rustup-init.exe` (default MSVC toolchain; needs
    [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) with
    "Desktop development with C++")
- A C compiler for the vendored Hash9 build (cc/gcc/clang on Linux/macOS, MSVC on Windows)
- ~2 GB disk for build artifacts, ~1 GB for chain data

## Linux / macOS

```bash
# daemon + CLI tools (headless, no GUI deps)
cargo build --release --bins

# GUI wallet (egui)
cargo build --release --features gui --bin tri7_wallet_gui

# run the full test suite
cargo test --release
```

Binaries land in `target/release/`: `follow_tip` (the daemon), `tri7_wallet_gui`,
`balances`, `stake_mint`, validation tools.

Headless servers: build without `--features gui` — the GUI code is feature-gated
and adds egui/eframe dependencies only when requested.

## Windows

Full Windows walk-through (rustup + MSVC Build Tools + commands): see
**[BUILDING.md](BUILDING.md#2-install-the-rust-toolchain-once)**.

### Native build (recommended — this is what CI uses)

```powershell
# in PowerShell, from the repo root
cargo build --release --bins                  # daemon + tools
cargo build --release --features gui --bin tri7_wallet_gui   # GUI wallet
cargo test --release --lib                    # tests
```

Output: `target\release\follow_tip.exe`, `target\release\tri7_wallet_gui.exe`.

### Cross-compiling from Linux (alternative)

```bash
rustup target add x86_64-pc-windows-gnu
# Debian/Ubuntu: sudo apt install mingw-w64
cargo build --release --target x86_64-pc-windows-gnu --bins
# -> target/x86_64-pc-windows-gnu/release/follow_tip.exe
```

The GUI cross-build also works under the gnu toolchain; if a graphics-backend
issue appears, prefer the native Windows build (or CI artifacts).

## macOS

```bash
cargo build --release --bins
cargo build --release --features gui --bin tri7_wallet_gui
cargo test --release --lib
```

## Running

### Daemon (tri7d)

```bash
./target/release/follow_tip \
  --daemon <peer-addr:port> \        # repeatable; first entry replaces the default
  --rpc-port 19112 \                 # native JSON-RPC, loopback-only
  --conf /etc/tri7/triangles.conf \  # optional; rpcuser/rpcpassword, stake=0|1, tor/i2p targets
  --state-dir /var/lib/tri7 \        # tipstate.json + block index + wallet snapshots
  --forever
```

- `stake=1` in the conf enables continuous live staking (wallet keys required).
- Tor/I2P: `.onion` targets dial via tor SOCKS (127.0.0.1:9050), `.b32.i2p`
  via i2p SOCKS (127.0.0.1:4447). Inbound Tor needs a HiddenServiceDir pointing
  at the P2P port (see `deploy/tri7d.service` for a worked example).
- `--status` prints tip/peer/health JSON (exit 0 healthy, 3 degraded).

### GUI wallet

```bash
./target/release/tri7_wallet_gui            # opens the wallet window
./target/release/tri7_wallet_gui --selfcheck   # headless state-machine roundtrip
```

Default wallet path `/root/.triangles/wallet.dat` (read-only); the RPC default
endpoints are `127.0.0.1:19112` then `127.0.0.1:19114`. Sending is a
two-step flow: **Sign — build transaction** (local signing, real keys) then
**Broadcast** (relays via tri7d). The Messages page is the smsg secure
messaging client; the Explorer queries the local node only — never an
external service.

The offline `--selfcheck` diagnostic requires a synthetically funded **disposable** wallet
fixture and a UTXO snapshot anchored by a full block hash. If the snapshot
lags the local tip, its archive and index must reconcile the complete linked
tail to that exact tip hash. Missing or stale coverage fails the diagnostic
before signing. The ordinary Send action uses the same coverage proof and
checks the current local tip before and after signing. With a configured
node it also requires newly executed RPC reads to agree on the tip and
reported sync status; RPC failure does not fall back to offline signing.
Historical balances remain viewable, but a failed reload or stale snapshot
cannot authorize a new Send build. With RPC disabled, verify the local
snapshot independently: newer chain activity may be missing. The diagnostic
and Send checks are not independent consensus validation or payment tests;
broadcast remains independently validated by the daemon.

#### Exchange offer inspector

Open **Messages → Exchange**, or select an incoming SWAP/1 offer or reply
and use its Inspect button. The offline inspector verifies the TRI signing
addresses, exact signed quantities, offer ID, optional reply and expiration.
It accepts the uppercase, single-TRI-side subset of SWAP/1 and checks TRI
amounts using six decimal places. Editing a message invalidates the result.

This is a signed-terms preview only. Replies bind a short offer ID rather
than the full terms. Signatures do not establish funds or identity, and
signing addresses are not other-chain payment destinations. No signing,
message sending, order matching, atomic swaps or settlement are enabled by
the inspector.

### systemd

See `deploy/tri7d.service`, `deploy/tri7d-health.{service,timer}`, and
`deploy/install_tri7d.sh` (Linux installer: user, dirs, units, healthcheck).

## Restoring a seed wallet

The current GUI derives receiving addresses at `m/44'/2223'/0'/0/i`, where
`i` is the address index. Older wallets used `m/44'/2222'/0'/0/i`. The
restore wizard previews both paths at a chosen receiving index without
contacting the node. For a current HD restore, an optional reference
address must match the current path at that index and the chosen address
count must include the index. Select **Recover older keys (2222)** to import
the first 1–10,000
receiving keys into a new wallet file. This mode requires a saved public
address that matches only the older path at the selected index. It stages
and reopens the new file before publishing it without overwriting an
existing file. Recovered key birth times are marked as unknown so older transactions are
eligible for historical scanning.

Legacy recovery imports a fixed range of ordinary compressed keys. The
wallet file does not store an HD seed or coin-type counter, and new
addresses are not automatically derived from the legacy phrase. Keep the
original phrase, passphrase and wallet file backup; also back up the new
wallet file and protect it as you would any unencrypted wallet. It does not
scan balances, restore non-receiving paths or independently imported keys,
or move funds. New HD wallets and seed migration still use the current path.
The same words and passphrase produce different addresses on those paths.

Keep the original wallet file. Before relying on a restore, compare a known
receiving address at the same index. An empty balance on the current path
does not establish that the older wallet is empty. A phrase cannot recreate
independently generated or imported keys.

## CI

Every push builds and tests on Linux, Windows, and macOS
(`.github/workflows/ci.yml`); Windows runs produce `follow_tip.exe` +
`tri7_wallet_gui.exe` artifacts on the Actions page.

## Building from source

If you would rather not use a release artifact, this repository builds
everything from source with a standard Rust toolchain — GUI wallet and node
daemon alike. Start at **[BUILDING.md](BUILDING.md)**.

## Notes

- Wallet files are opened **read-only**; the GUI's "New Address" creates keys
  in a separate 0600 keystore (`~/.tri7_gui/keystore.json`), never writes
  wallet.dat.
- The chain replay is byte-exact with the deployed legacy client, including
  era-specific validation envelopes (see `docs/pos-consensus-spec.md`).
