# Combined recipient feature development candidate

This branch combines native ENS validation (merged TRI7 #21), ENS Send UI #25, onion validation #24, onion Send UI #26 and opt-in receiving proof/setup #27. It is a **draft integration candidate for disposable development builds**, not a replacement for independent component review or a release. Dependencies: triangles-sdk ENS bridge #19; classic compatibility/opt-in responder triangles_v5 #39. The existing updater remains unchanged.

The Send page offers explicit ENS and onion lookup next to the ordinary literal-recipient workflow. Starting either lookup cancels pending evidence from the other; accepting a verified result invalidates previous signed review. These actions never initiate transactions. Receive can prepare a public onion proof using the existing Sign Message page, then explicitly publish or revoke the public manifest. Providing a local proof does not provision or establish an onion service.

Hermes acceptance gates:
- Run the normal seven-job TRI7 matrix; verify exact candidate head and tree. Run SDK bridge tests separately. Confirm package/configuration, provider behavior and subprocess termination using mock local fixtures only.
- Test ENS lookup, recheck, changed record, direct-address regression, stale wallet/form, timeout/cancel, unsupported P2SH and external mode. Verify the final literal destination before any separate transaction review.
- Test classic and TRI7 port selection, invalid hostname, exact destination, mismatched signature, protocol compatibility, frame cap, timeout/cancel, no default fallback and no local wallet material in requests.
- Test receiver default off, prepare via existing sign page, explicit publication, no overwrite, revoke, wallet/host change, local proof status and once-per-session response. A prepared proof is public and cannot be recalled from peers.
- Test switching between ENS/onion lookups, simultaneous UI interactions, navigation, wallet switch and past signed review; stale evidence must not survive. No real wallets, real funds, production endpoints or releases. Build artifacts are disposable test-only.

Do not merge this combined draft as a shortcut around component CI, reviews or independent interoperability testing.
