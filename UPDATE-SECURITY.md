# TRI desktop release trust policy (proposal, v1)

Scope: `SamiAhmed7777/triangles_v5` (classic C++/Qt) and
`SamiAhmed7777/tri7` (Rust). This document and the offline conformance
tests do not enable a downloader or installer, change any release job,
or authorize a production signing key.

## Current implementations

- TRI7: `src/updater.rs` checks GitHub Releases at startup and every six
  hours; the download requires a user action. It checks the release-note
  SHA256 and payload format, provides platform-specific installation paths
  and has a previous-executable restore path. Its own documentation
  explicitly distinguishes integrity checks from signature authentication.
- Classic: `scripts/sign-release.sh` and `doc/release-process.md`
  describe detached PGP signatures and SHA256SUMS. The desktop code does
  not expose an identified equivalent of the TRI7 updater. Release
  distribution workflows are not in-wallet update clients.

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
