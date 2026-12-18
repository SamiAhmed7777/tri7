# Recipient feature acceptance (disposable only)

This is a handoff for Hermes, not authorization for a production release. Keep #28 draft until exact-head CI, independent review and cross-client testing pass. Component PRs #24–27 and SDK #19 / classic #39 remain subject to their own gates. Refresh any changed base before merging; verify the final tree. Do not bypass review, amend a reviewed candidate, or force-merge.

## Runtime staging

- On each target use the reviewed SDK head and its lockfile. Run `npm ci --prefix ens-runtime --ignore-scripts --no-audit --no-fund` and `node ens-runtime/build.mjs ens-stage`. The staged runtime is self-contained for a matching OS and architecture.
- Carry the generated two SHA-256 pins into the GUI **build** environment, verify they correspond to the independently reviewed build inputs, and place the runtime folder beside the resulting GUI executable in a protected installation directory. The manifest is not a trust root. Hash checking is not a substitute for secure installation permissions; a local user able to replace executable files can also race checks. Build-pinned mode never falls back to PATH. Explicit development path overrides must both be supplied.
- With mock fixtures, check valid/modified/missing/symlinked files, invalid pins, partial override, resolver failures, cancellation, name changes, stale evidence, and unchanged literal-address behavior. No default RPC; configure a trusted HTTPS endpoint only for isolated tests. Do not use real addresses or an external service.
- Windows/macOS/Linux native CI must pass; then test the real development package on each platform. Verify licenses, Node provenance, platform code signing and packaging separately before any release.

## Isolated onion interoperability

Use disposable profiles, synthetic fixture identities and a locally controlled simulated transport. No real wallets or money. Validate #39 classic responder and TRI7 #28 sender/receiver independently, then repeat both directions where supported. Verify correct port selection (classic 24112, TRI7 24113), exact host/valid signed public address, rejection on mismatched proof, default disabled, explicit publish/revoke, no unsolicited or automatic send, timeouts and stale evidence. Confirm revoked/rotated identity is refused for new requests. A copied onion address isn't evidence of service reachability. Proof publication is public and cannot recall already shared data. The Rust synthetic test checks the TRI7 sender/parser against a published fixture; it does not prove actual Tor/classic interoperability. Real hosted Tor provisioning is out of scope.

## Installer and updater gates

- Verify candidate hashes and test artifacts, review all changed paths; no consensus or production root change.
- On disposable installations test fresh install, update, corrupt state, high-water/rollback policy, busy-wallet restore, interruption/restart and rollback without using real wallet data.
- Production root/key ceremony and hosted TUF repository/packaging are still blocked; Windows actual installer/rollback validation remains outstanding. Restart install must remain disabled.
- No production keys, signing, release publication, deployment or actual payments. Record exact heads, trees, test evidence and unresolved blockers before any separately authorized release decision.
