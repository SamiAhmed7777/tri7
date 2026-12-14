# Triangles — CHECKLOCKTIMEVERIFY Soft Fork Plan

**Status: proposal for review. No code written, no branch created, nothing deployed.**

The purpose of this document is for you to be able to say yes or no with full
understanding. It explains what the change is, why it is a *soft* fork, what has to
be built, what can go wrong, and what I would need from you to start.

---

## 1. What we are actually trying to buy

Today a swap on Triangles is a **signed promise**. Two parties agree terms over
secure messaging, then each sends on their own chain. Either can default. The
signature proves *who* broke their word; it cannot prevent them.

`OP_CHECKLOCKTIMEVERIFY` (CLTV, BIP65) is the missing half of an **atomic swap**.
With it a script can say:

> "This output is spendable by whoever knows the secret — *but not before* block N,
> after which the original owner can take it back."

That single primitive is what makes both legs inseparable:

1. Alice locks her TRI in a CLTV+hashlock script. She can reclaim it after block N.
2. Bob locks his BTC the same way on Bitcoin.
3. Alice claims Bob's BTC by revealing the secret. That revelation lets Bob claim
   Alice's TRI.
4. If anyone stalls, the other reclaims after the deadline.

Neither party can be robbed by the other stalling, because stalling is exactly what
the timeout defends against. **That is the whole value: it converts trust into
mathematics.**

---

## 2. What is in the tree today — verified, not assumed

These are the facts the plan is built on. Each was read from source.

| Fact | Evidence |
|---|---|
| `OP_NOP2 = 0xb1` is defined | `src/script.h:183` |
| `OP_NOP2` is an **unassigned no-op** | `src/script.cpp:417` — falls through `case OP_NOP1: case OP_NOP2: ... break;` |
| No `SCRIPT_VERIFY_*` flags exist | grep across `src/script.h`/`script.cpp` returns nothing |
| `VerifyScript` takes **no flags argument** | `src/script.cpp:1718` — signature is `(scriptSig, scriptPubKey, txTo, nIn, nHashType)` |
| `nLockTime` exists on transactions | `src/main.h:532` |
| Locktime *is* enforced on tx inclusion | `src/main.cpp:3446` — `if (!tx.IsFinal(nHeight, GetBlockTime()))` |
| `IsFinal()` already distinguishes height vs timestamp | `src/main.h:573-585` with `LOCKTIME_THRESHOLD` |
| **No versionbits/BIP9 framework** | grep for `versionbits`/`DEPLOYMENT_` returns nothing |
| Legacy `IsSuperMajority` **does** exist | `src/main.cpp:3574` |

**Two consequences fall straight out of that table:**

**(a) This is easier than a from-scratch BIP65 port.** Bitcoin's CLTV needed a
machinery change because `VerifyScript` had no flags. Here the same is true — but the
locktime comparison logic already exists and is already correct in `IsFinal()`. CLTV
is essentially *reusing that comparison inside the interpreter*, not inventing it.

**(b) There is no activation framework at all.** This is the bigger job, and it is
the part that deserves the most care. There is no BIP9. There is only
`IsSuperMajority`, which is the older "90% of last N blocks are version ≥ X" rule.
That is workable but blunter than BIP9.

---

## 3. Why this is a soft fork

A soft fork is a tightening: blocks valid under the new rules are also valid under the
old rules, so nodes that never upgrade keep following the same chain. CLTV qualifies
because:

- Before: `OP_NOP2` is a no-op, so a script containing it succeeds.
- After: `OP_NOP2` **fails** unless the locktime condition holds.

We are only ever making scripts fail that previously succeeded — never the reverse.
Unupgraded nodes accept the new blocks. **No chain split, no replay, no new coin.**

The one risk that makes this different from a pure tightening: any *existing* UTXO
whose script contains `OP_NOP2` becomes unspendable once the rule activates. That is
the single most important pre-flight check, and it is check 1 below.

---

## 4. What has to be built

### 4.1 Script verification flags — the enabling refactor

`VerifyScript` currently has no flags parameter. CLTV must be conditional: enforced
on the main chain after activation, but still a no-op when validating historical
blocks from before activation, otherwise we cannot sync our own chain history.

So the change is:

- Introduce a flags bitfield (`SCRIPT_VERIFY_CHECKLOCKTIMEVERIFY` first; the rest can
  come later or never).
- Thread it through `VerifyScript` → `EvalScript` → `CheckInputs`.
- **Reindex/replay must pass the flags appropriate to the block being validated**,
  derived from activation state at that height. Getting this wrong means either
  failing to sync history or accepting invalid new blocks — the two worst outcomes.

This is the part I would build and test first, with no behaviour change at all. Adding
a flag that nothing reads is a safe, reviewable step.

### 4.2 The opcode itself

In `EvalScript`, `OP_NOP2` becomes:

1. If the flag is not set → behave exactly as today (no-op).
2. Pop the top stack item, interpret it as a number (with the standard 5-byte limit).
3. Fail if it is negative.
4. Fail if `txTo.nLockTime` and the argument are not the same *kind* — one is
   a height (< `LOCKTIME_THRESHOLD`), the other a timestamp. Mixing them is a known
   footgun and BIP65 rejects it explicitly.
5. Fail if the argument is greater than `txTo.nLockTime`.
6. Fail if the input's `nSequence` is final, because a final input means `nLockTime`
   is not enforced at all — a subtle BIP65 requirement that is easy to miss.
7. Otherwise push nothing and continue.

Every one of those seven lines is a test case. They are also almost exactly Bitcoin's
own BIP65 test vectors, which we can reuse.

### 4.3 Activation

Two honest options, and this is a decision for you.

**Option A — `IsSuperMajority`, reuse what exists.** Lowest code, uses proven
machinery. Downside: no automatic timeout, and it activates on a single version bump
rather than a signal bit, which makes it harder to coordinate across independent
operators later. The version in the tree already supports this.

**Option B — a minimal BIP9-style `versionbits` implementation.** Signals a specific
bit in the block version, has a start/end window and a lock-in threshold. This is what
every modern coin uses and what external operators will expect to see. More code
(a few hundred lines plus state tracking), but it is the right long-term primitive and
we would want it for every future upgrade anyway.

My recommendation: **Option B**, done minimally — one deployment, one bit. It is more
work, but the alternative is that the *second* upgrade has to replace the framework,
and the second upgrade is the one where everyone is already watching.

### 4.4 Tests — the part that decides whether this ships

- All seven failure modes above, each with a red/green pair.
- Locktime kind mismatch (height vs timestamp) rejected.
- Final `nSequence` rejected.
- Pre-activation blocks with `OP_NOP2` still validate as no-ops.
- **The pre-flight scan** (see §5.1) as a permanent test, not a one-off script.
- A full regtest cycle: build the CLTV script, lock, attempt early spend (must fail),
  wait, spend (must succeed), then the expiry path (must return funds).

Without this last one, "it compiles" is all we would know.

---

## 5. What can go wrong

### 5.1 Existing UTXOs using OP_NOP2 become unspendable

**This is the real hazard.** If any current output's script contains `OP_NOP2` in an
executed position, activating CLTV can make it permanently unspendable, and its owner
loses funds.

Before activation this must be measured, not assumed: scan the UTXO set for scripts
containing `0xb1`, and confirm the count. If it is zero — likely, since only
hand-crafted scripts would contain an unassigned no-op — we are clear. If it is not
zero, activation needs a carve-out or must be abandoned.

**I will not write activation code until that number is known.**

### 5.2 Replay of historical blocks

If flags are applied unconditionally, our own chain fails to validate from genesis and
every node that reindexes is bricked. This is why §4.1 threads activation state by
height, and why the pre-activation test exists.

### 5.3 Silent divergence between tri7 and the C++ wallet

Two implementations must agree exactly, or the moment one node upgrades and another
does not, balances diverge. This is why the test vectors matter more than the code:
both implementations must be run against the *same* vectors, and the vectors should
come from Bitcoin's BIP65 corpus wherever behaviour is equivalent.

### 5.4 Activation never reached

If signalling never hits the threshold, the fork never activates. That is a *safe*
failure — nothing breaks — but it means work sitting idle. It needs a monitoring
story: a way to see current signalling percentage across the network, which today does
not exist and would need building.

### 5.5 The 3-peer problem

Coordination needs independent operators. With three nodes, all yours, "90% of
blocks" is not a meaningful signal — it is us agreeing with ourselves. Activation is
technically fine in that situation, but the governance story is thin, and if new
independent nodes appear later they will be told to upgrade by an authority rather
than by their own observation.

**This is the honest strategic weakness of doing the fork now.** It works, but it is
not a demonstration of decentralized coordination. That is not a reason to refuse —
it is a reason to be clear-eyed in the release notes rather than claiming a community
consensus we did not have.

---

## 6. Estimate

| Piece | Effort | Risk |
|---|---|---|
| Flags plumbing, no behaviour change | 1 day | low |
| Opcode implementation + unit vectors | 1–2 days | medium — the seven rules |
| Activation framework (Option B) | 2–3 days | medium |
| Regtest end-to-end swap cycle | 1–2 days | medium |
| UTXO pre-flight scan | hours | low |
| Docs / release notes / operator guide | 1 day | low |

Roughly **1.5–2 weeks** of careful work, dominated by testing, not by typing.

---

## 7. What I need from you before starting

1. **Which activation mechanism** — Option A (`IsSuperMajority`, cheap) or
   Option B (minimal BIP9, recommended).
2. **Permission for the UTXO scan** — read-only, on your node's data. If the answer is
   anything other than "zero scripts contain OP_NOP2", I stop and report before
   writing activation code.
3. **Agreement to run it as TDD** — red test first for each of the seven rules, so the
   behaviour is proven rather than asserted.
4. **Your expectation on timing** — this is a consensus change. If you want it done
   fast, I will tell you where the shortcuts would be and why I would not take them.

---

## 8. What this still does not give you

Even with CLTV, a swap needs **someone to swap with**. The primitive makes it safe;
it does not make it popular. CLTV is the right foundation for a real swap feature, but
it does not substitute for the exposure work in the companion document.

Both are worth doing. They solve different problems.
