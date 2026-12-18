# ENS recipient integration

The SDK's read-only resolver is in [triangles-sdk/ens.js](https://github.com/SamiAhmed7777/triangles-sdk/blob/main/ens.js).
This native adapter is the TRI7 validation boundary for a future desktop lookup
action, not a live ENS resolver or a change to the send form.

- Use Ethereum mainnet and registered TRI coin type 2223 (not 2222).
- A trusted operator-configured ENS resolver must resolve and recheck the
  canonical name, safe-block reference and record before the user accepts it.
- Independently decode the raw record with the native wallet adapter and
  compare the result against the displayed full literal address.
- Preserve the ordinary TRI7 sender validation. The current Send form
  accepts P2PKH only; P2SH records may be decoded for inspection but are
  refused by the send-candidate gate. Do not reinterpret a P2SH record.
- Lookup only on explicit action, never when typing. Discard stale results
  when the name or recipient field changes, and request confirmation again
  if the resolver returns different evidence. No automatic send.
- No default provider, live wallet, real funds, consensus, or release changes.

Offline regression tests use public synthetic fixtures shared with the SDK.
Run `cargo test ens_record::tests`. Actual desktop transport and UI are
separate pending integration steps.
