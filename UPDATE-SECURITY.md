# TRI desktop release trust policy (proposal, v1)

Scope: `SamiAhmed7777/triangles_v5` (classic C++/Qt) and
`SamiAhmed7777/tri7` (Rust). This document and the offline conformance
tests do not enable a downloader or installer, change any release job,
or authorize a production signing key.

## Implementations before this branch (superseded)

Before the authenticated-updater branch, TRI7's `src/updater.rs` checked
GitHub Releases and release-note SHA256 digests (integrity, not signature
authentication), and the classic desktop code had no in-wallet updater
(only detached PGP release signing scripts). Both are superseded by the
TUF-based implementation described under "Implementation status" below; no
GitHub/release-note authentication fallback remains.

## Shared signed manifest specification

Use The Update Framework (TUF) 1.x metadata and a maintained implementation
rather than a custom signature format:
https://theupdateframework.github.io/specification/latest/

Maintain independent trust roots, metadata namespaces, durable version
history and stable channels for each product. Select root metadata from a
trusted installed build, never from a release response alone. Establish
offline root and release signing roles, threshold approval, documented
key rotation and recovery before enabling an update client. GitHub account
access, HTTPS, release notes, SHA256SUMS and Git tags alone are not sufficient
authentication for unattended updates.

The authenticated TUF targets entry contains length and SHA256 hash, with
custom fields `schema: 1`, `product: "tri7" | "triangles_v5"`,
`channel: "stable"`, `version` (canonical numeric version, three components
for TRI7 and four for classic), `platform`, and `package`. The client
chooses the target from a local allowlist appropriate to the installed
product, OS, architecture and package type. The example test target names
are synthetic; production names must be derived from reviewed packaging
metadata, not guessed.

The verified target must match the installed product/channel/platform/package,
a strictly newer version than the running executable, and not be older
than the persisted highest verified release version. Equal high-water
versions may be retried after an interrupted download. Metadata version
rollback, expiration, threshold signatures and root rotation are governed
by TUF, not by the custom fields. Record the authenticated high-water mark
durably before staging; a failed save blocks staging. Reject missing,
malformed or incompatible metadata and mismatched lengths/hashes.
No fallback to unverified release notes.

## User experience and installation boundaries

1. Automatic metadata checks may be quiet, but clearly label an
   unverified release as unavailable for managed installation.
2. After authenticated metadata and policy checks, offer a background
   download preference; stage in an application-owned private temporary
   directory outside wallet and blockchain directories. Bound transfer
   size; verify finished bytes; retain no failed partial payload.
3. Default to explicit install approval. An optional restart-install mode
   remains a separate future milestone, disabled until signing, platform
   packaging and clean-shutdown behavior are independently verified.
4. Never modify seed/keys, wallet files, chainstate, block data or settings
   as part of application replacement. Never install during a transaction,
   staking transition, wallet write, or active database shutdown.
5. Prefer each OS package manager for managed installations. Preserve
   data-path settings, avoid privilege escalation, and keep an independently
   verified previous executable where supported. A local, deliberate rollback
   must not reset the network update high-water mark. If database compatibility
   is uncertain, stop and offer recovery instructions instead of replacing data.

## Acceptance gates

The offline Python conformance tests exercise the *post-authentication*
target policy only. They do not implement TUF, signature verification,
network fetching, durable state, or native wallet integration. Run
`python3 -m unittest discover -s tests/update_policy -v` from the repository root
(or `python -m unittest discover -s tests/update_policy -v` on Windows).

Before implementing or enabling managed downloads: select maintained TUF
clients, agree on product trust roots, pass official metadata validation
and key-rotation test vectors, test signature/expiry/replay failures, and
validate real package mappings. Before enabling restart installation:
exercise interruption, restart, failed install, restore and data preservation
on disposable Windows, macOS and Linux profiles. Use synthetic files only;
no real wallets, funds, broadcast, or release publication.

## Implementation status (authenticated updater branch)

- **TRI7** now verifies update metadata with The Update Framework 1.x via the
  maintained AWS Labs `tough` client (`src/update_tuf.rs`). The client selects a
  target only from the authenticated targets metadata by matching the local
  allowlist (`product=tri7`, `channel=stable`, platform, package), enforces
  strictly-newer-than-installed and durable high-water policy, records the
  high-water mark with fsync before staging, downloads into a private staging
  directory with bounded length/SHA256 verification, and deletes failed
  partials. GitHub Releases / release-note digests are no longer consulted.
- **Classic** (`triangles_v5`) adds `src/update/updateclient.{h,cpp}` and
  `updatepolicy.{h,cpp}` plus the native `contrib/tri-update-verifier` helper
  (also `tough` 0.24.1, since no maintained C++ TUF client exists). The Qt
  options dialog exposes explicit Check / Download / Install / Restore
  actions, a background-download preference and a disabled restart-install
  control. The C++ layer re-checks the shared post-authentication policy,
  durable high-water, staged length/SHA256, install safety guards and
  data-preserving replacement/rollback.
- **Disabled until review:** optional installation upon restart is exposed as
  a separate preference surface only, but it is compiled off in TRI7
  (`RESTART_INSTALL_APPROVED = false`) and always refused by the classic
  manager until signing, platform packaging and clean-shutdown behavior are
  independently reviewed and validated. No production trust root is shipped in
  either repository; without an installed root, managed updates report
  unavailable and stage nothing.
- **Tests:** synthetic TUF fixtures generated with `python-tuf` 6.0.0
  (`tests/update_tuf/generate_fixtures.py`) cover valid selection, expiry,
  root rotation (valid and missing old signature), signature thresholds,
  metadata rollback, tampered metadata/payloads, high-water persistence
  failure, corrupt state, background download preference, restart-install
  refusal, rollback and wallet/blockchain data preservation. CI runs the
  updater suites on Linux, Windows and macOS.
- **Remaining blockers before production enablement:** offline production
  root/release key ceremony and threshold policy, real TUF repository hosting
  at the configured endpoints, reviewed production package/asset mappings,
  independent review of restart-install and clean shutdown, and real
  platform installer validation with production keys. The synthetic tests
  validate the verification and replacement logic, not a production signing
  ceremony.
