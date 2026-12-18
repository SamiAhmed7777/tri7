# Experimental TRI7 opt-in onion receiving address

This responder is off by default. It requires the node's current public onion hostname file and a deliberately prepared public proof associated with the exact loaded wallet filename. The peer handler never opens the wallet or calls a signing API.

For isolated testing only: in Receive, select an existing address stored in the disposable wallet, expand **Receive by onion address (opt-in)**, select **Prepare proof in Sign Message**, explicitly sign the prefilled hostname, return to Receive, select the same address and then select **Publish signed public receiving address**. The wallet validates the proof and creates a new file without overwriting an existing one. **Check local proof** validates that file, not live reachability; **Revoke public receiving address** removes the file. For headless test fixtures the format beside the exact wallet filename (e.g. wallet.dat.onion-payment.json) is:

```json
{"enabled":true,"onion":"<canonical local v3 hostname>","address":"<chosen mainnet P2PKH address>","signature":"<base64 compact wallet message signature>"}
```

The placeholders are not valid records. Never put a private key, seed, passphrase or Tor key in this file. The configuration is explicit and public: anyone who obtains the proof can link that receiving address to the onion identity. An inbound loopback connection could be Tor, I2P, or another local forwarder; this is not an inbound Tor authentication guarantee. Remote senders independently authenticate their outbound Tor destination. Only one empty request per inbound loopback connection is serviced, with a conservative global rate gate. No automatic retries.

The node requires its configured wallet path, enabled listener, and a consistent public hostname from onion_address.txt, hidden_service/hostname or tor/hostname in its state directory. It rejects invalid signatures, testnet/unrecognized addresses, mismatched or changed hostnames, symlink/nonregular/oversized files and unknown fields. Removing or disabling the proof stops new responses; already shared data cannot be recalled. Rotation requires a new public proof and a new recipient lookup. There is no automatic publication, address allocation or Tor provisioning. The local GUI setup is unavailable in external/read-only wallet mode.

Hermes: run cargo test onion_advertisement::tests, cargo test onion_recipient::tests, the full Rust suite and GUI builds. Test simulated inbound loopback with the synthetic proof, missing/disabled/revoked manifest, malformed request, non-loopback/outbound peer, repeated request, changed wallet/host, and bounded processing; verify no wallet reads, signing calls, automatic send or funds. Test the corresponding sender draft PR #26 using isolated Tor/mock fixtures, not public onion services. Source not compiled locally; do not merge or enable until reviewed and tested.
