# Atomic swap readiness — no activation

## Review on 2026-12-20

Classic: src/script.h assigns OP_NOP2; src/script.cpp treats it as a
no-op. src/main.h has transaction-level nLockTime and sequence finality,
but this is not a script-enforced recovery deadline. src/main.cpp
applies IsStandard/AreInputsStandard on mainnet relay. A conditional
redeem script alone does not establish network acceptance.

TRI7: src/legacy.rs serializes locktime; src/spend.rs verify_input and
verify_p2sh_input use a template-based verifier, and P2SH delegates to
multisig parsing. src/swap.rs explicitly describes SWAP/1 as signed
over-the-counter promises, not atomic settlement. It is not enough to
change the GUI or reuse the name of an opcode.

## Readiness work

This branch introduces a test-only reference check for the numeric
transaction-locktime conditions associated with a future BIP65-style
CLTV review. It does not alter script consensus,
permit new templates, construct or sign swap transactions, or activate
anything on any network. Identical cases are used in Classic and TRI7.
No height, deployment threshold or activation method is proposed.

Before any consensus changes:
- Complete audit of historical script semantics and chain replay in both
  nodes, including transaction finality, sequence, canonical encodings,
  script flags, stack semantics and deployment compatibility.
- Determine whether a separately reviewed protocol can safely use existing
  transaction finality and multisig; do not assume pre-signed recovery
  transactions are reliable given legacy transaction-ID malleability.
- If an opcode upgrade is selected, specify activation, script number
  decoding, full interpreter/template parity, block and mempool paths,
  relay rules, wallet signing and recovery. Retain historical behavior
  before activation; require explicit network governance approval.
- Run a common consensus-vector suite and isolated-chain interoperability
  tests (refund, interrupted negotiation, expiry, reorg, fees, restart,
  backup/recovery; BTC, ETH and chain-specific USDT are separate adapters).
- Only a reviewed, activated and interoperable implementation may expose
  atomic settlement as available in either wallet; do not report signed
  offers or unauthenticated prices as verified trades.

The UI is explicitly non-atomic until those gates are met. No production
funds or consensus rules are touched.

## Stage 2: operand and transaction boundary tests

Both clients now carry matching test-only signed-magnitude operand checks
(including empty stack, invalid input, five-byte boundary, and unchanged
stack). The Classic native test additionally checks strict transaction
finality boundaries using CTransaction::IsFinal; TRI7 checks that native
transaction serialization preserves locktime and sequence. These are
isolated synthetic cases, not real settlement, script activation, or
testnet admission. No test publishes transactions. Minimal encoding and
other script-policy decisions remain separate from this reference.

Native acceptance must eventually use a disposable local TRI network and
a disposable Bitcoin regtest node with version-pinned binaries, isolated
data directories, no external peers, and independently verified settlement
and recovery. A passing reference or wire-format check does not establish
that a swap is safe or supported by either chain.
