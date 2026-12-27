# Coinstake-time parity (tri7 vs classic)

Scope of the fix in `src/stake.rs` (`assemble_pos_block`): classic's
`CheckCoinStakeTimestamp` requires block.nTime to equal vtx[1].nTime precisely
(the signature hash itself excludes `nTime`, so the equality is an explicit
consensus requirement, not a signature-validity one). The pre-fix tri7 mint
path could raise `block.nTime` above the coinstake time when an extra mempool
tx carried a later timestamp, minting blocks classic rejected.

The fix: `block_time = coinstake.time`; extra txs dated later than the
coinstake are dropped (the same rule main.cpp:3803-3805 applies to future-dated
txs). The coinstake itself is left untouched.

Parity boundary (explicit):
- Applies to future mints. Blocks minted before the fix that were
  already accepted on the classic chain are not re-checked or rewritten; the
  historical drifted-block handling is unchanged.
- Classic-client behavior is out of scope for this change — classic keeps its
  own `CheckCoinStakeTimestamp` reject rule; tri7 now mints blocks that satisfy
  it.
- Verified by `stake::tests::coinstake_time_equals_block_time_when_extra_tx_is_later`
  (block time == coinstake time, later-dated extra tx dropped, coinstake
  untouched) plus the full `cargo test --lib stake::` suite (18 passed).
