# Windows staged installer contract (candidate, not enabled in updater)

The regular installer remains a normal interactive/silent NSIS installer. Managed
updates require a different path. The updater must not run that ordinary mode
against a remembered installation directory or infer success from a file's
existence.

Release CI builds an exact payload manifest of the GUI executable, embedded
trust root, bundled Tor/I2P binaries, licenses, and bundled certificates. The
installer's PE version resource contains:

- ProductVersion: release version.
- PrivateBuild: SHA256 of the exact packaged GUI executable.
- SpecialBuild: SHA256 of the exact packaged payload manifest.
- Comments: the stage-contract identifier.

These are only authoritative after the installer itself is authenticated by
the existing TUF client. No new key, unsigned fallback, or trust-root change is
introduced.

The stage-only operation uses a fresh private scratch directory, a random nonce
file in that directory, and NSIS's explicit last, unquoted directory override.
The stage nonce must match exactly. Missing or mismatched stage markers cause
failure rather than registry or default-directory fallback. Stage mode extracts
only the declared files and manifest, then exits before creating wallet/node
paths, registry entries, shortcuts, or uninstaller.

`scripts/windows-staged-package.ps1` is a standalone candidate transaction
implementation, exercised with synthetic Windows installation fixtures only.
It derives the actual destination from the current GUI executable's exact
`bin/tri7_wallet_gui.exe` location; ordinary NSIS never runs in the live
destination. It authenticates the installer/resource/manifest/image identities,
rejects paths outside the managed whitelist, checks all file hashes, prepares
destination-side siblings, uses atomic replacement for each existing file, and
verifies the new installed image against the authenticated installer resource.
A managed file failure reverses applied changes using verified prior bytes;
wallet files, chain data, and unrelated files are never in the replacement list.
The GUI binary is committed last. Recovery journal and backups remain for
inspection; the candidate does not relaunch or update registry/shortcuts.

## Gates before production integration

- Real Windows CI proves payload-only installation with spaces, missing/bad
  nonce rejection, exact manifest and GUI hash, actual prior-to-candidate staged
  application, locked-file rollback, and wallet marker preservation.
- The existing GUI installer one-click is deliberately blocked. The candidate
  script does not yet implement startup detection/recovery after process death
  or power interruption, a durable multi-file transaction commit protocol, or
  integrated selected-profile relaunch. Do not expose an installer target to
  clients that cannot safely complete this path.
- A future GUI integration must require cooperative owned-node shutdown and
  exact per-target user consent, verify the live root and executable, prove
  recovery after interrupted replacement, and run a complete isolated
  old-installed-client to new-installed-client lifecycle.
- An already installed 7.0.4 updater contains its older wrapper. Its behavior
  cannot be changed before the first upgrade. The legacy bootstrap needs its
  own tested safe procedure before any signed production offer; don't bypass
  authentication or ask users to use unrelated binaries.

Portable one-click updates and authenticated metadata checks are separate from
this installer packaging candidate.
