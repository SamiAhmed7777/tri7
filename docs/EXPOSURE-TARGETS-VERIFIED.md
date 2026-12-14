# Triangles — Verified Exposure Targets

**Status:** research only. Nothing has been submitted anywhere. Every row below was
verified against the live GitHub API or the repo's own files on 2026-12-13/14; each
says exactly *how* it was verified so you can re-check it yourself.

The point of this document is to separate the three things people conflate:

1. **Registries that accept a coin** — a pull request that gets merged and ships to
   users. Real, durable exposure.
2. **Lists that are effectively invite-only** — no self-serve path. Pursuing these is
   a business conversation, not a code contribution.
3. **Projects that would reject Triangles on technical grounds** — worth knowing so
   no time is wasted.

---

## 1. Genuine, self-serve targets

### 1.1 SLIP-0044 — coin type registry  ★ highest leverage

| | |
|---|---|
| Repo | `satoshilabs/slips` |
| File | `slip-0044.md` (verified: 96,103 chars, ~1,504 table rows, one line per coin) |
| Mechanism | Add one row to a markdown table, open a PR |
| Who reads it | Trezor, Ledger, and most HD-wallet implementations derive paths from this table |

This is the highest-value single edit available. A `coin_type` here is what lets any
SLIP-0044-aware wallet derive Triangles addresses at `m/44'/<coin_type>'/0'/0/0`
instead of failing or defaulting to Bitcoin's slot.

**Before submitting** we must pick a free coin type. The registry reserve ranges and
the next free number need checking at submission time — I will not guess a number,
because a collision with an existing coin is the one mistake that gets a PR closed.

---

### 1.2 `cryptocoinjs/coininfo` — JS coin parameter registry  ★ highest practical value

| | |
|---|---|
| Repo | `cryptocoinjs/coininfo` |
| Mechanism | One file per coin under `lib/coins/` |
| Verified layout | `bch.js, blk.js, btc.js, btg.js, cbn.js, city.js, dash.js, dcr.js, dgb.js, dnr.js, doge.js, grs.js, ...` |
| Who reads it | It is the coin-parameter dependency behind a large part of the JS wallet ecosystem |

**Why this one matters most in practice:** the file format is *exactly* the
information we already have in `protocol.h`/`main.cpp`, and the pattern is proven —
it is full of Bitcoin forks of precisely this shape. Adding Triangles is a
mechanical, low-risk contribution that a maintainer can review in minutes.

Parameters already verified from your source:

| Field | Values | Source |
|---|---|---|
| name | Triangles | — |
| unit | TRI | — |
| per1 | 1e8 | — |
| hashGenesisBlock | `7e7a6e4dd5fe895106fca912dfbacaeaf2a89e76c6a588df8ff96e0e18b96021` | `main.h:75` |
| port (P2P) | 24112 | `net_bootstrap.h:23` |
| portRpc | 19112 | `net_bootstrap.h:25` |
| magic (wire) | `0x70, 0x35, 0x22, 0x05` | `main.cpp:4868` |
| base58 PUBKEY_ADDRESS | 65 | `base58.h:281` |
| target spacing | 120 s | `main.cpp:59` |
| consensus | PoS (with PoW genesis exemption) | `main.cpp` PoS limits |
| maturity | 7 blocks | `main.cpp:65` |
| stake min age | 1 hour | `main.cpp:60` |

Still needed before the file can be written: `messagePrefix` (the signed-message
magic), the P2SH and WIF base58 prefixes, and any bech32 HRP if one exists. Those
live in `base58.h` and need reading properly rather than inferring.

---

### 1.3 `spothq/cryptocurrency-icons` — icon set  (easy, wide reach)

| | |
|---|---|
| Repo | `spothq/cryptocurrency-icons` |
| Verified | 2,757 stars, not archived, last push 2024-08-19 |
| Mechanism | **Issues, not PRs.** Their README states verbatim: *"We don't accept pull request contributions for new or updated icons at this time. Open an issue and we'll do the icon for you."* |
| Action | Open an issue using their `add-currency` template |

Low effort, real visibility (this package ships in countless apps via npm), but it is
only an icon — it does not make Triangles usable anywhere. Do it, but don't mistake it
for the main event.

---

### 1.4 `trezor/trezor-firmware` — hardware wallet support  (high value, high effort)

| | |
|---|---|
| Repo | `trezor/trezor-firmware` |
| Verified | 1,887 stars, active (pushed 2026-12-14), one `.json` per Bitcoin fork under `common/defs/bitcoin/` |
| Pattern | `actinium.json`, `axe.json`, `bgold.json`, `bcash.json`, ... each with a matching `.png` |

The registry format genuinely accommodates Bitcoin forks, and there are dozens there.
**But** a JSON file alone is not support: Trezor requires a signing implementation
and test vectors, and their review is strict. This is worth the effort *only* once
there is a reason for users to want Triangles on a Trezor — i.e. after liquidity
exists. Revisit later, do not start here.

---

## 2. Not self-serve — do not spend PR effort here

| Project | Reality |
|---|---|
| `mempool/mempool` | Bitcoin-only by design. Would need a fork of the whole project, not a contribution. |
| `btcpayserver/btcpayserver` | Wants a full integration + maintainer commitment; approaches are partnership conversations, not PRs. |
| `bitcoinjs/bitcoinjs-lib` | A library, not a coin registry. Nothing to add. Verified: root listing has no coin registry at all. |

---

## 3. What this list does *not* get you

Being honest about the ceiling, because it matters more than the list:

- **None of these list a coin on an exchange.** An exchange listing remains a
  business decision that follows liquidity and demand, not a merged PR.
- **None of these create counterparties.** They create *legibility* — a wallet dev
  can add Triangles support without reverse-engineering your source.
- The actual bottleneck measured earlier: **3 peers, all yours.** Registry entries
  do not change that number. Independent node operators do.

---

## 4. Recommended order

1. **`coininfo` file** — highest practical value, lowest risk, format already proven
   by dozens of forks. One PR.
2. **SLIP-0044 row** — highest structural value. Requires choosing a free coin type
   carefully; one wrong number closes the PR.
3. **Icon issue** — trivial, do it in the same sitting.
4. **Trezor** — defer until there is liquidity to justify the engineering.

All four need your sign-off before anything is posted under your name. Nothing in
this document has been submitted or published.
