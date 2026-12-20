# TRI-MARKET/1 local preview (experimental)

Open **Overview → TRI market — mainnet snapshot preview → Import local market
snapshot**, paste a JSON document, and select **Import snapshot**. Example
schema only; these are **not real quotes**, and the timestamp below is a
synthetic test fixture—not current market data:

```json
{"version":"TRI-MARKET/1","network":"mainnet","asOf":1800000000,"quotes":{"BTC":{"price":"0.00000001","source":"reference","tradeCount":0},"ETH":{"price":"0.000035710000000001","source":"reported-settlement","tradeCount":2},"USDT":{"price":"0.125","source":"reference","tradeCount":0}}}
```

Each price is quote asset units per one whole TRI. Price strings are exact
decimal text, not floating-point arithmetic: no signs, scientific notation,
zero prices or leading zeroes; at most 18 integer and 18 fractional digits.
Missing pairs are unavailable. Testnet snapshots are not accepted by this
mainnet-only UI preview. Reference prices have zero reported trades;
reported-settlement prices have 1–1,000,000 reported trades. Neither source
is trusted from JSON alone. Displayed source labels always say *unverified*.

Reject malformed, oversized (>4096 bytes), wrong-network, future-dated
(>60 seconds) and invalid-clock inputs. A quote older than one hour is
unavailable as a current price. Changes to the input invalidate the preview;
clear removes the input and imported snapshot. Close/reopen discards the
session-only snapshot. The preview is independent of wallet balance and
introduces no external queries, order broadcast, wallet access or settlement.

A signed SWAP/1 offer is **not** a completed trade. This preview does not
derive a verified market price; independent chain confirmation of both
settlement legs and reorg-aware provenance would be needed for that.
This development milestone does not enable live settlement or assert
atomicity.

## Development verification

Run the headless tests and then compile the GUI:

```sh
cargo test --lib market_snapshot
cargo check --features gui --bin tri7_wallet_gui
```

Verify manually with a recent local test timestamp in the synthetic fixture,
a stale fixture and a testnet fixture. Ensure missing quotes and stale
snapshots display Unavailable, exact fractional text is retained, reported
sources remain clearly marked unverified and invalid imports replace the
previous result.
