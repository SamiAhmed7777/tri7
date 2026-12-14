# Upstream submission drafts — Triangles (TRI)

**Nothing here has been submitted.** These are files staged in tri7 so they are
reviewable, versioned and backed up. Posting them under your name is a separate,
explicit decision.

## Why this directory exists

You asked me to add Triangles to four projects. Three are viable, one is not, and
one has a blocker that has to be decided before anything is filed. The blocker is
not cosmetic — see §0.

---

## §0. BLOCKER: the SLIP-44 coin type is already taken

Triangles derives at `m/44'/2222'/0'/0/i`, hardcoded in two places:

- `triangles_v5/src/hdwallet.h:19` — `TRI_COIN_TYPE = 2222u`
- `tri7/src/seed.rs:57` — `pub const TRI_COIN_TYPE: u32 = 2222;`

**SLIP-44 number 2222 belongs to Coinweb (CWEB).** That is not a near-miss or a
technicality; it is a registered, published allocation:

```
2221: ASK   ASK
2222: CWEB  Coinweb
```

The code comment in `seed.rs` is honest that this was never registered — it calls
2222 the "de-facto namespace shared with the TRIdock web wallet". That was a
practical choice at the time and it works for existing wallets. But it means:

- We **cannot** submit `2222` to SLIP-44. It would be rejected, correctly.
- Every registry that carries a `slip44`/`bip44_cointype` field
  (trezor, bitcoinlib, and several wallets) is keyed on that number.

**Verified free candidates:** 2223 is unallocated and adjacent to the intended
2222. The 2223–2300 block is entirely free. 2223 is my recommendation: closest
possible to what is already deployed, so the migration story is "shift by one".

### The three options

**Option A — register 2223 and migrate.** One-line change in two codebases,
plus a wallet-migration note. Existing wallets derived at 2222 keep working
(wallets store their derivation path), but any *new* wallet derives at 2223 and
would not be recovered by a 2222-restoring flow. Cleanest long-term, slight
inconsistency in the short term.

**Option B — stay on 2222, never register.** Everything continues to work
exactly as today. Cost: Triangles can never appear in SLIP-44-keyed registries
with a correct number, because filing 2222 is a collision with a live coin.

**Option C — register 2223 and keep 2222 as a legacy derivation.** New wallets
use 2223; the software accepts 2222 when restoring. Costs a bit of code, gets
both. This is what I would pick if you want the registries without breaking
anyone.

I have written the drafts below using **2223**, because that is the only number
that can be submitted. If you prefer Option B, the drafts change to remove the
`slip44`/`bip44_cointype` fields and the two registries that require them drop
out entirely.

---

## §1. `cryptocoinjs/coininfo` — READY

File: `coininfo/tri.js`

One file under `lib/coins/`, matching the verified layout (the directory is full
of Bitcoin forks: `bch.js, btg.js, dash.js, dgb.js, doge.js, grs.js, ...`).

Every parameter traces to source:

| Field | Value | Source |
|---|---|---|
| hashGenesisBlock | `7e7a6e4d...6021` | `main.h:75` |
| port | 24112 | `net_bootstrap.h:23` |
| portRpc | 19112 | `net_bootstrap.h:25` |
| magic | `0x05223570` | `main.cpp:4868` (`70 35 22 05` little-endian) |
| public | `0x41` | `base58.h:281` (65) |
| scripthash | `0x1c` | `base58.h:282` (28) |
| private (WIF) | `0xc1` | `base58.h:410` (`128 + 65` = 193) |
| messagePrefix | `\x18Triangles Signed Message:\n` | `main.cpp:445` |
| blocktimeSeconds | 120 | `main.cpp:59` |

Two honest gaps, marked in comments rather than faked:

- **`seedsDns: []`** — no DNS seeds are defined in the source. I will not invent
  hostnames.
- **No bech32** — the source has no SegWit, so no `bip49/84/141` entries and no
  bech32 prefix.
- BIP32 bytes use standard `0x0488B21E / 0x0488ADE4` because the source defines
  no Triangles-specific ones. Dogecoin's coininfo entry does exactly the same.

---

## §2. `trezor/trezor-common` — READY (one field to confirm)

File: `defs/bitcoin/triangles.json` + `triangles.png`

Verified: 110 files in `defs/bitcoin/`, one JSON + one PNG per coin, and the
schema fits Bitcoin forks (`bgold.json` read in full as the template).

**Important expectation-setting:** a merged JSON file does **not** mean a Trezor
will accept Triangles. Trezor requires a signing implementation and test vectors
for a coin to be spendable. What this file unlocks is *recognition* — the device
and Suite can identify the coin, and it is the prerequisite for real support.
Do not let anyone describe this as "Triangles on Trezor".

Fields that need confirming rather than assuming:

| Field | Status |
|---|---|
| `address_type` | 65 — confirmed |
| `address_type_p2sh` | 28 — confirmed |
| `slip44` | **2223** per §0, or omit under Option B |
| `signed_message_header` | confirmed, `main.cpp:445` |
| `hash_genesis_block` | confirmed |
| `blocktime_seconds` | 120 — confirmed |
| `curve_name` | secp256k1 — confirmed (`hdwallet.h`, `key.cpp`) |
| `xprv_magic` / `xpub_magic` | standard `0x0488ADE4`/`0x0488B21E`, per §1 reasoning |
| `min/max_address_length` | **needs deriving** from prefix 65 — not guessed here |
| `dust_limit`, `default_fee_b` | **needs measuring from a live tx** — not guessed |
| `segwit`, `taproot`, `decred` | all `false` — confirmed by absence in source |

I have deliberately not filled the fee/dust fields. Trezor reviewers check them,
and a wrong number causes silent fee bugs on real hardware. They need a live
transaction to read, not an estimate.

---

## §3. `1200wd/bitcoinlib` (Python) — READY

File: `bitcoinlib/triangles.json`

Verified: 699 stars, active (pushed 2026-12-09), definitions live in
`bitcoinlib/data/networks.json` — 11 networks, dogecoin and litecoin included.
The dogecoin entry is a near-perfect template for a Bitcoin fork.

Values come from the same source-derived table as §1. `fee_default` is set
conservatively and should be sanity-checked against a real Triangles tx before
filing.

**Correction to note:** you listed this as "bitcoinlib (Python)". The active
project is **`1200wd/bitcoinlib`** — `1200km/bitcoinlib` returns 404. Worth
knowing so the PR goes to the right place.

---

## §4. `trustwallet/assets` — CANNOT FILE YET

This one cannot be submitted and I want to be blunt about why rather than
sending it and letting it be closed.

Their README states verbatim:

> "Please note that **brand new tokens are not accepted**, the projects have to
> be sound, with information available, and **non-minimal circulation**."

Triangles has ~227,032 TRI supply and a three-node network. By their own stated
criteria it would be rejected on arrival. Filing it would burn credibility for
nothing.

Also note: Trust Wallet's GitHub repo is oriented to **tokens on existing
chains**. A native UTXO chain like Triangles needs their `blockchains/<chain>/`
structure *plus* their own chain-integration review — not a drop-in JSON. The
`info.json` I drafted is the shape it would eventually take, but it is not the
whole requirement.

**Recommendation: defer this one.** It is the right target once there is
circulation and liquidity. Filing it now is the one submission on your list most
likely to get a "closed won't fix".

---

## §5. `Swyftx/crypto-address-validator` — NOT POSSIBLE

**The repository is archived.** Verified: `archived=true`, last push
2023-11-19. Archived GitHub repos are read-only — PRs cannot be opened against
them. This target has been dead for two years.

If address validation is the goal, the live successor is `swyftx/`'s or
`ExodusMovement/crypto-address-validator`'s actively maintained fork — that
needs identifying before anything can be filed there. Not worth resolving until
the higher-value targets in §1–§3 are done.

---

## What I need from you

1. **Coin type decision (§0)** — Option A, B, or C. Everything else is blocked
   on this, and Option C is my recommendation.
2. **Permission to derive the remaining Trezor fields** — `min/max_address_length`
   comes from the address scheme; `dust_limit` and `default_fee_b` need reading a
   real transaction from your node.
3. **Confirmation that nothing gets filed until you say go**, one repository at
   a time. I will show you the exact diff for each before it goes anywhere.

Nothing has been submitted. No upstream repo has been forked, cloned or touched.
