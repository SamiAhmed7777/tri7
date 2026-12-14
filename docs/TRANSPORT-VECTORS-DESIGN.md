# Triangles — transport vectors architecture

**Status:** design proposal, nothing implemented beyond what the "Current state" section records.
**Scope:** how Triangles gains content (files/images) and low-power radio, without changing consensus.
**Author:** prepared for Sami Ahmed, 2026-12-13.

---

## 1. The constraint that shapes everything

Triangles consensus is fixed for this work. That means:

- No new transaction types, no new block fields, no new opcodes.
- No change to block size, header format, or validation rules.
- Anything we add must be **invisible to a node that doesn't implement it**.

The legacy C++ client and the Rust `tri7` client must keep agreeing on blocks. Every design choice below is filtered through that: if it would fork the chain or make an old node reject a block, it is out.

This single constraint kills the obvious answers and produces the right one.

---

## 2. What we are actually trying to do

Three asks, which turn out to share one foundation:

| Ask | What it really needs |
|---|---|
| Send a file or image in a message | Move bytes between two parties, larger than a message, without the chain |
| Broadcast over low-power radio | Move small items over a link that is slow, lossy and duty-cycled |
| Add more transports generally | A link-agnostic way to describe and move data |

All three are **"move opaque bytes over whatever link exists."** That is one component, not three.

---

## 3. Why the obvious approaches fail

### 3.1 Putting files on chain
Every node stores it forever; blocks balloon; consensus changes required. Rejected — violates §1.

### 3.2 Putting files inside secure messages
Verified against the current source:

- `SMSG_MAX_MSG_BYTES = 4096` (`src/smessage.h:32`) — user-visible cap per message.
- `SMSG_RETENTION = 60*60*48` (`src/smessage.h:24`) — **48 hours**, then pruned.
- Proof of work per message: requires 17 leading zero bits (`smessage.cpp:3585-3587`), i.e. ~131,072 HMAC rounds per message.

So a 3 MB photo ≈ **750 messages ≈ 750 separate PoW solves**, with early chunks expiring before the last is sent. Not viable.

### 3.3 "Just send a hash" / base64
A hash is a **pointer, not content**. `sha256:abc…` tells the recipient *what* the file is but not *where* to get it. Base64 is an encoding, not compression — it makes files **33% larger**. What is actually needed is: content addressing **plus** a place to fetch from. That is §4.

### 3.4 Full node over radio
Verified numbers:

- LoRa data rates: **0.3–37.5 kbps** (Semtech/LoRa Alliance range; 0.3–11 kbps typical LoRaWAN).
- EU bands are duty-cycle limited: **1%** in the common 868 MHz sub-bands (Meshtastic's docs quote 10% for EU_433/EU_868, and firmware enforces a rolling-hour budget).

A Triangles block is up to **1,000,000 bytes** (`MAX_BLOCK_SIZE`, `src/spend.rs:47`). At 5 kbps that is **~1,600 seconds of continuous transmit** — impossible under a duty cycle measured in tens of seconds per hour.

**Conclusion: radio cannot carry blocks. It can carry transactions, block headers (80 bytes), and secure messages.** Radio is a *side channel*, not a peer transport. Designing it as anything else would ship something that never works in the field.

---

## 4. The core design: a blob layer

One new subsystem, no consensus impact.

### 4.1 Concepts

- **Blob** — an opaque byte string (file, image, audio). Compressed on ingest.
- **BlobId** — `SHA-256` of the *stored* bytes. Self-certifying: whoever holds the bytes can prove they are the right bytes.
- **Chunk** — a transport-sized window of a blob (default 48 KiB), carrying `(BlobId, index, total, last, data)`.
- **Assembler** — client-side state that accepts chunks in any order, reports gaps, and refuses to complete until every chunk is present and the whole hash matches.

### 4.2 Properties that matter

- **Content addressed:** two nodes holding the same file compute the same id independently. No coordination, no registry.
- **Verifiable on arrival:** each chunk is placed by index; the assembled file must hash to the id. A corrupt or malicious transfer is detected, not trusted.
- **Transport agnostic:** a chunk is just bytes plus a small header. It can travel in a P2P message, over `smsg`, over a radio packet, or on a USB stick.
- **No chain contact:** a message or wallet record carries only the 32-byte id.

### 4.3 How a file gets sent — the two-phase flow

1. **Announce:** sender ingests the file → gets `BlobId`. Sends a small smsg containing the id, a display name, size and MIME hint (fits in the 4096-byte cap easily).
2. **Fetch:** recipient asks peers "who has `BlobId`?", receives chunks from whoever answers, verifies, assembles, stores locally.

The message is a *reference*, not a payload. This is why it works under the 4096-byte cap with zero protocol change.

### 4.4 Where blobs live
A local store on each node that opted in: `<datadir>/blobs/<shard>/<id>.blob`. Nodes may act as relays for blobs they hold; the store is bounded by an operator-set quota. **Blobs are never written to the chain and never required for validation.**

---

## 5. The transport abstraction

Today, transport is inferred from the address string:

- `.onion` → Tor (`net.cpp:357`)
- `.b32.i2p` / `.i2p` → I2P (`net.cpp:348`)
- anything else → clearnet

This works and needs no rewrite. The proposal is to add a **link profile** concept alongside it — not replacing address detection, but describing what a link can *carry*:

| Profile | MTU | Typical rate | Carries |
|---|---|---|---|
| clearnet | 32 MiB (`MAX_SIZE`) | high | everything |
| Tor | 32 MiB | medium | everything |
| I2P | 32 MiB | medium | everything |
| radio | ~200 B | 0.3–37 kbps | ids, headers, txs, small messages |

The **only** thing a link profile changes is the chunk size a sender picks and whether blobs are allowed at all. The message and blob formats are identical across links.

### 5.1 Why not a big trait/inversion refactor
The existing dispatcher is a plain `else if (strCommand == …)` chain in `main.cpp` and unknown commands fall through harmlessly — verified. A new message type is additive and old nodes ignore it. Introducing a full transport-trait abstraction would be a large, risky refactor for no functional gain at this stage. **Add link profiles as data, not as an abstraction layer.**

---

## 6. Radio, concretely

### 6.1 Scope
Radio is a **store-and-forward side channel for small items**:

- **Can carry:** transaction broadcasts, 80-byte block headers (for light/follow-tip clients), and ids of blobs (never blobs themselves).
- **Cannot carry:** blocks, full blobs. State this in the UI so nobody expects to sync over LoRa.

### 6.2 Protocol choice
Two viable paths, and I recommend evaluating rather than committing now:

- **Reticulum (RNS)** — an existing stack explicitly built for "high-latency, low-bandwidth links", documented to work over "any medium supporting at least a half-duplex channel with throughput greater than 5 bits per second and an MTU of 500 bytes". It already solves routing, addressing, and retries for exactly this class of link.
- **Bespoke framing** — a small store-and-forward layer of our own over a radio modem.

Reticulum is the stronger option on paper: it has already paid the cost of the hard parts (path discovery, MTU handling, link establishment). Its MTU floor of 500 bytes is *above* our 200-byte LoRa assumption, which is the one open question — it suggests Reticulum expects packet radio with larger MTU than raw LoRa.

**Recommendation: prototype against Reticulum first.** If its MTU floor rules out raw LoRa, fall back to bespoke framing for the 200-byte case.

### 6.3 Duty cycle is a first-class design constraint
At 1% duty cycle, a node may transmit ~36 seconds per hour. That must be modelled in the queue: a bounded outbound queue with priority (transaction > header > id announcement), and a scheduler that never exceeds the legal budget. A design that ignores this will be illegal in the EU and unusable in practice.

---

## 7. Current state of the I2P work (finishing what exists)

This is the "finish previous work" part, and it needs an honest status because the code and the tests disagree.

### 7.1 What is verified working
- **Vendored i2pd is complete and byte-faithful.** 352 upstream files present, 0 missing, only `PINNED-UPSTREAM.md` added locally. Version 3.0.0, commit `137dde2f…`, archive SHA-256 `df71a35e0064cb4d064b92ad4f8a2076aead3dc86f2df93ae7d3f957dd04ec14` — I recomputed this from upstream and it matches the pin exactly.
- **i2pd is spawned as a supervised child process**, not linked in: `node_supervisor.rs` writes `i2pd.conf` (loopback-only SOCKS 4447, SAM 7656, webconsole disabled on Windows), starts the binary, and tracks its SOCKS port. This works today.
- **Address detection and dialing** for `.b32.i2p` is in place in `net.cpp`.

### 7.2 What is incomplete
- **`src/gui/embedded_i2p.rs` is 44 lines and is only an ownership guard.** It tracks "one process-global router with fixed paths" and rejects conflicting restarts. It contains **no native bridge**.
- **A test already references a bridge that does not exist:** `gui/tests.rs:5487` is gated behind `feature = "embedded-i2p"` and calls `EmbeddedI2pRuntime::native_is_running()` / `stop_native()`. Those symbols are absent, so **enabling that feature would fail to compile**.
- **The `embedded-i2p` Cargo feature is declared but empty** (`embedded-i2p = []`) — it gates nothing.
- **`build.rs` has no i2pd/cmake linking.** The uncommitted tree in `/root/tri7` adds `cmake = "0.1"` to `[build-dependencies]` (Cargo.toml:9) but nothing consumes it — `cargo` reports `unused dependency cmake`. The clean tree at the committed HEAD has no `cmake` dependency at all, so this exists only in that working copy, not in the repository.

### 7.3 The decision this forces
There are two different things called "embedded I2P", and the previous work conflated them:

| | (A) Supervised child process | (B) Linked in-process router |
|---|---|---|
| Status | **Working today** | Not started |
| How | Spawn `i2pd`, talk SAM/SOCKS | Compile i2pd `libi2pd`, call its C API |
| User sees | One wallet icon, hidden child | One process |
| Cost | Low (done) | High: C++ build, global state, shutdown races |
| Risk | Process can be killed; respawn logic | i2pd's process-global contexts make double-init unsafe — exactly what the 44-line guard is warning about |

**Recommendation: finish (A) and delete the false promise of (B).** Specifically:

1. Remove the `EmbeddedI2pRuntime` test, or implement it honestly against the *supervised child* (a `stop_native()` that stops the child is meaningful; `native_is_running()` in a linked sense is not).
2. Make `embedded-i2p` gate something real or remove the feature flag.
3. Keep the lifecycle guard — it is genuinely useful for the child process and has a passing test.

This finishes the work in the sense that matters: **no feature flag that promises a bridge that doesn't exist, and no test that cannot compile.**

---

## 8. Phasing

| Phase | Deliverable | Chain risk | Value |
|---|---|---|---|
| **0** | Finish I2P: remove the phantom bridge test, make or drop the feature flag | none | Removes a broken promise; unblocks `--features embedded-i2p` |
| **1** | Blob store + assembler (local only, unit-tested) | none | Foundation; provable without network |
| **2** | Blob announce over smsg + fetch over existing P2P | none | **Files and images actually work** |
| **3** | Link profiles + chunk sizing per transport | none | Blobs over Tor/I2P without change |
| **4** | Radio spike: Reticulum evaluation, transaction/header relay only | none | Proves or kills the radio path cheaply |

Phase 2 is the answer to "could we send files or images": yes, and it arrives without touching consensus.

---

## 9. What this design deliberately does not do

- **No chain changes.** Stated once more because it is the whole point.
- **No GPL code from pwb.** The `.pwb` bundle format was reviewed and is GPL-3.0 while tri7 is MIT; this design borrows the *idea* of content-addressed chunks and implements it independently.
- **No tokio.** tri7 is threaded/synchronous; pwb is async. Nothing here requires an async runtime.
- **No claim that radio will sync a node.** It will not, and the UI must say so.

---

## 10. Open questions for Sami

1. **Blob quota per node** — default cap (e.g. 2 GiB), and should relaying blobs be opt-in or default-on?
2. **I2P direction** — confirm (A) supervised child is the finished state, and the in-process router is dropped for now.
3. **Radio hardware** — do you have LoRa modules to test against, or is this greenfield? (Determines whether phase 4 is a spike or a paper exercise.)
4. **Blob retention** — should a node keep blobs it fetched forever, or expire them like smsg's 48h?

---

## Appendix — verified facts used above

| Claim | Source |
|---|---|
| smsg user payload cap 4096 bytes | `src/smessage.h:32` |
| smsg retention 48 h | `src/smessage.h:24` |
| smsg PoW = 17 leading zero bits | `src/smessage.cpp:3585-3587` |
| Block size cap 1,000,000 bytes | `src/spend.rs:47` |
| Block header 80 bytes | `src/addrindex.rs:2438`, `src/kernel.rs:324` |
| P2P max message 32 MiB | `src/serialize.h:30` (`MAX_SIZE`) |
| Transport inferred from address string | `src/net.cpp:348`, `:357` |
| Vendored i2pd: 352 files, 0 missing | `comm` against upstream clone |
| i2pd pin hash matches upstream | recomputed `df71a35e…` |
| `EmbeddedI2pRuntime` absent from source | `src/gui/embedded_i2p.rs` is 44 lines, no bridge |
| Test referencing it is feature-gated | `src/gui/tests.rs:5487` |
| `embedded-i2p` feature is empty | `Cargo.toml` (uncommitted diff) |
| LoRa 0.3–37.5 kbps | Semtech / LoRa Alliance published ranges |
| Reticulum MTU floor 500 B, >5 bps | Reticulum documentation |
| EU duty cycle 1% / 10% depending on band | Meshtastic documentation |
