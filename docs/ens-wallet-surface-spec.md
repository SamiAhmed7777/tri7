# ENS across every wallet surface — shared specification

Status: DESIGN, agreed with the owner. Implements in BOTH the classic wallet
(`triangles_v5`, C++) and tri7 (Rust), so a user can use an ENS name from any
wallet surface, in either wallet.

Owner decisions this document records:
- ENS must be available in ALL forms of the wallet, not just the GUI.
- `sendtoaddress` must accept a name directly.
- The RPC surface must carry the full ENS verb set.
- A reverse lookup must only be possible for names the wallet HOLDS.

## 1. The ENS facts this design rests on

From the ENS specification (docs.ens.domains, EIP-181, EIP-2304, ENSIP-11,
ENSIP-19):

1. **Forward resolution**: a name -> an address. Resolution always starts on
   Ethereum Mainnet; the destination chain is selected by **SLIP-44 coin
   type**. TRI is coin type **2223** (registered; tri7's legacy paper-wallet
   path was 2222, the current registered path is 2223).
2. **The address record is bytes in the chain's NATIVE format**
   (EIP-2304). For TRI the record is the **P2PKH script** (25 bytes:
   `76 a9 14 <hash160> 88 ac`). The base58 ADDRESS is then
   `base58(0x41 || hash160 || checksum4)` - i.e. the address payload is a
   21-byte value: a VERSION byte (65 = 0x41 for P2PKH, 28 = 0x1c for
   P2SH) followed by the 20-byte hash160. The record is NOT the base58
   text, and the version byte is part of the address, not of the record.
3. **Reverse records** live under `<hex(address)>.<chain-namespace>.reverse`
   and are set by a Reverse Registrar. Critically, EIP-181 says:
   "Anyone can configure a name to resolve to an address, regardless of
   ownership of that address. Reverse records allow the owner of an address
   to claim a name as authoritative for that address."
4. **A reverse record alone is never enough.** The ENS docs are explicit:
   "After retrieving a name from reverse resolution, you must verify it by
   performing a forward resolution on that name to confirm it still resolves
   to the original address. This prevents spoofing or misconfiguration."
5. **Reverse registrars are deployed only on Ethereum Mainnet and EVM L2s**
   (Arbitrum, Base, Linea, Optimism, Scroll). There is no generic
   SLIP-44 reverse namespace for a non-EVM chain.

Consequence of (5): a TRI address has NO ENS reverse namespace to claim.
So the standard ENS reverse-record mechanism cannot carry a TRI primary
name. Section 4 specifies the wallet-local replacement.

## 2. The resolver is OUTSIDE the wallet

The wallet never speaks the resolver protocol. It runs an explicitly
configured, trusted **resolver bridge** process and validates the reply.

Already implemented in tri7's GUI (`src/gui/ens_flow.rs`), and now required
as a shared daemon-level component:

- The bridge endpoint is configured explicitly. HTTPS only. Length-capped.
- The bridge BINARY is pinned by build hash (tri7) / build pin (classic).
- The reply is a bounded JSON document (tri7: 4096 bytes max) with
  `deny_unknown_fields` — an unexpected field is a rejection, not a
  shrug.
- The reply is validated against the CURRENT chain state, not trusted
  because the resolver said so.

The bridge contract (unchanged from tri7's GUI flow, now shared):

```
request  -> bridge
reply    <- { "ok": bool,
               "candidate": {
                 "name":         "<canonical name>",
                 "address":      "<base58 TRI address>",
                 "record":       "0x<hex EIP-2304 record>",
                 "chainId":      1,
                 "coinType":     2223,
                 "blockNumber":  "<decimal string>",
                 "blockHash":    "0x<32 bytes hex>"
               },
               "error": null }
```

The `record` is the EIP-2304 address record for coin type 2223: the 20-byte
TRI payload. The wallet decodes it and checks it against the displayed
address (section 5).

## 3. The RPC verb set

All four verbs are registered in BOTH wallets, with identical names,
parameters and result shapes.

### 3.1 `resolveens <name>`

Forward resolution. Returns the resolved TRI address.

```
resolveens "alice.eth"
-> { "name": "alice.eth",
     "address": "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6",
     "record": "0x76a914e52ad667f06016fd1e318eb99fed679aacbe300f88ac",
     "chainId": 1,
     "coinType": 2223,
     "blockNumber": "12345678",
     "blockHash": "0x...." }
```

Errors:
- `-8` unknown name / malformed name
- `-5` the record does not decode to a valid TRI destination
- `-1` the resolver is not configured, or the lookup failed

### 3.2 `getensrecord <name> [key]`

Text records (EIP-634). Without `key`, returns the full map.

```
getensrecord "alice.eth"
-> { "name": "alice.eth", "text": { "url": "https://...", "com.twitter": "..." } }

getensrecord "alice.eth" "url"
-> { "name": "alice.eth", "key": "url", "value": "https://..." }
```

### 3.3 `validatename <name>`

Canonical form plus whether it resolves. NEVER spends, never signs.

```
validatename "Alice.ETH"
-> { "name": "alice.eth",
     "canonical": true,
     "resolves": true,
     "address": "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6" }
```

### 3.4 `lookupens <address>`

Reverse lookup — the wallet-scoped one. Section 4.

### 3.5 `setensname <address> <name>` (wallet-local reverse record)

Stores the wallet's own name for an address it holds. Section 4.

### 3.6 `listensnames`

The wallet's own name records. Section 4.

## 4. Reverse lookup: wallet-local records (Option A)

The owner chose Option A: the wallet keeps its own name records locally,
rather than relying on ENS's EVM-only reverse registrars.

### 4.1 The store

The wallet's EXISTING address-book / label store. Both wallets already have
one, and both are already address-keyed and legacy-compatible:

- tri7: `WalletKeys.names` — `Vec<(String address, String label)>` — written
  by `WalletHandle::set_label` (the legacy `name` row, `WriteName` parity).
- classic: `CWallet::mapAddressBook`, written by `SetAddressBookName`.

A name record is the label of an address, where the label is a canonical
ENS name. No new storage format, no new row type, no migration.

### 4.2 The rule: only names the wallet HOLDS

`lookupens <address>` MUST refuse, without any network query, when the
address is not held by the wallet:

- The address must be one of the wallet's keys (`WalletKeys.keys`) or its
  keypool (`WalletKeys.keypool`).
- A keypool address counts as HELD: its key row exists and it has not been
  handed out. It is a real wallet address.
- An address that is merely IN THE ADDRESS BOOK (someone else's address we
  labelled) is NOT held. It must be refused.

This makes the owner's constraint structurally true rather than a check
bolted on afterwards: the set of names the wallet can reverse-lookup is
exactly the set of names it stores, and the wallet can only store a name
against an address it holds.

The refusal is LOCAL and SILENT of network activity: no resolver query is
made, so nothing leaks about addresses the wallet does not hold.

### 4.3 The forward-check is mandatory

A stored name is never returned on trust. `lookupens` MUST:

1. Check the address is held (4.2). If not, refuse.
2. Read the wallet's stored name for it.
3. **Forward-resolve that name** for coin type 2223 and confirm the
   resolved address equals the queried address.
4. Only then return the name.
5. If the forward check fails or the record changed, return NO name (and
   say so) rather than the stored name.

This is the ENS-mandated spoofing defence (fact 4 above), and it also means
a stale or tampered local record cannot make the wallet display a name that
does not resolve to that address.

### 4.4 Result shape

```
lookupens "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6"
-> { "address": "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6",
     "name": "alice.eth",
     "forwardChecked": true }

lookupens "<an address we do not hold>"
-> error -8: "address is not held by this wallet"
```

`forwardChecked` is always true on success — the name is only returned
after the check.

## 5. The validation rules (both implementations, identical)

A resolved candidate is usable only if ALL of these hold:

1. The name is canonical: lowercase, ASCII, 2+ labels, the last label is a
   supported suffix, no label is empty, over 63 chars, starts/ends with
   `-`, or is a punycode `xn--` label.
2. The record is `0x` + lowercase hex.
3. The record decodes to EXACTLY a P2PKH or P2SH script form. Never an
   Ethereum address, never a bare public key, never a testnet record.
4. `chainId == 1` (Ethereum Mainnet — resolution always starts there) and
   `coinType == 2223` (TRI).
5. The decoded destination's base58 address equals the address the
   resolver displayed. A mismatch is a failure, not a warning.
6. The candidate's base58 address passes the wallet's own address
   validation.
7. `blockNumber` is a canonical decimal string with no leading zeros (except
   "0"), and `blockHash` is `0x` + 32 bytes of lowercase hex, not all zero.
8. When a PREVIOUS candidate for the same name exists, the new one must
   not change the name, the address, or the record, and its block must not
   go backwards. A changed recipient is REFUSED, and the operator must look
   up again and confirm.

Rules 1-8 already exist in tri7 (`src/ens_record.rs`,
`src/gui/ens_flow.rs`). The classic needs a C++ twin that implements the
SAME rules, and both sides validate against the SAME fixture file
(section 7).

## 6. The surfaces

### 6.1 `sendtoaddress` accepts a name

`sendtoaddress <name-or-address> <amount>` — when the first parameter is a
canonical ENS name rather than a base58 address, the daemon resolves it
through the bridge, applies the validation rules of section 5, and proceeds.

The resolved address is what gets spent to. The name is recorded in the
transaction's comment field if one was not supplied, so the spender can see
what they paid.

A name is NEVER resolved implicitly for an address-shaped string: a
base58 TRI address is used as-is. Only a canonical ENS name triggers a
lookup.

### 6.2 The GUI

tri7's GUI already has the ENS panel in the Send page. It moves to the
shared resolver module so the GUI and the RPC use one implementation.

The classic's Qt send entry (`src/qt/sendcoinsentry.cpp`) gains a name
field. Its existing placeholder reads "Enter a TRI address or .onion
address" and becomes "Enter a TRI address, .eth name or .onion address".

### 6.3 The CLI

Both wallets' CLIs reach the RPC, so the four verbs and the
name-accepting `sendtoaddress` work from the CLI with no extra work.

### 6.4 The RPC client's allowlist (tri7 GUI)

tri7's GUI RPC client (`src/gui/rpc_client.rs`) deliberately blocks
`sendtoaddress` and the key-export verbs. The new read-only ENS verbs are
added to the allowlist; `sendtoaddress` stays OUT.

## 7. The shared fixture file

Both implementations validate against ONE fixture file, so they cannot
drift. It lives in the tri7 repo (`docs/reference/ens-vectors.json`) and is
copied into the classic repo by the classic PR.

Each vector: a name, the wire record, the expected outcome, and the
expected error if the vector is a rejection.

```
{ "name": "alice.eth",
  "record": "0x76a914e52ad667f06016fd1e318eb99fed679aacbe300f88ac",
  "address": "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6",
  "chainId": 1, "coinType": 2223,
  "expect": "accept" }

{ "name": "alice.eth",
  "record": "0x000000000000000000000000e52ad667f06016fd1e318eb99fed679aacbe3",
  "expect": "reject", "why": "a bare public key is not a script" }

{ "name": "alice.eth", "coinType": 60, "expect": "reject",
  "why": "Ethereum coin type, not TRI" }
```

Both test suites read the fixture and assert the same outcomes. A
mismatch fails BOTH suites.

## 8. What this does NOT do

- It does not SET ENS names on-chain. Setting a name needs an EVM
  transaction (or the operator's chosen registrar). The wallet READS names
  and, for reverse, keeps its own local record.
- It does not claim an ENS reverse namespace for TRI. Section 4 replaces
  that mechanism rather than pretending it works.
- It does not trust the resolver. Every answer is validated (section 5),
  and the re-check rule (rule 8) applies to the send path too.
- It does not add Unstoppable. Unstoppable's multichain resolution is ENS
  underneath for `.eth` names, so once the forward path works a `.crypto`
  name carrying a TRI record resolves through the same coin-type-2223
  lookup. That is a separate, later change.
