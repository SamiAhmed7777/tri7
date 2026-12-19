# Onion recipient validation (classic compatibility)

This is an offline adapter for the classic wallet recipient-response format.
It verifies the literal TRI destination, wallet message signature and explicit
requested onion against the authenticated connection identity supplied by the
caller. It is not a Tor connection implementation or an automatic send.

To complete issue #22, wire the adapter to an explicit, bounded, Tor-only
lookup action; do not treat peer gossip, a wallet signature alone, or user
input as authenticated connection provenance. Fail on stale/mismatched
responses and show the full requested hostname and receiving address for
approval. No keys, funds or network access are needed for these unit tests.

A recipient-side responder must be opt-in, use a dedicated receiving address,
and never disclose wallet details unexpectedly. Verify actual classic/TRI7
interoperability with a disposable isolated test stack before enabling the UI.

Run `cargo test onion_recipient::tests`.
