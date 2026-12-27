//! Exercise the actual CLI across process boundaries. Public BIP39 test data only.
use serde_json::{json, Value};
use std::{fs, process::Command};
use tri7_core::{
    blockindex::{build_index, save_caches, BuildOracle},
    legacy::{hash_to_display, Block, Tx, Vin, Vout},
    spend, wallet,
};

#[test]
fn restored_wallet_selfcheck_survives_restart_and_rejects_stale_snapshots() {
    let words = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    for (legacy, address) in [
        (false, "TVV38ypCEuAZVcvbE3WFMgKcqdUxAzSnVr"),
        (true, "TSp4ApzLKoZ3SdHCHT6nTL6WP4Nhxdnpds"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("wallet.dat");
        if legacy {
            wallet::recover_legacy_wallet_from_seed(&path, words, "25th word", 3, address, 2)
                .unwrap();
        } else {
            wallet::restore_wallet_from_seed(&path, words, "25th word", 3).unwrap();
        }
        let keys = wallet::read_wallet(&path).unwrap();
        let key = keys.keys.iter().find(|k| k.address == address).unwrap();
        let script: String = spend::script_pubkey_p2pkh(&key.pubkey)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let before = fs::read(&path).unwrap();
        let tip = |height: u64, byte: u8| {
            let data = json!({
                "height": height, "blockhash": hash_to_display(&[byte; 32]),
                "window_base": height, "entries": []
            });
            fs::write(dir.join("tipstate.json"), data.to_string()).unwrap();
        };
        let snapshot = |height: u64, byte: u8, amount: u64| {
            let data = json!({
                "height": height, "covered_tip_hash": hash_to_display(&[byte; 32]),
                "count": 1, "total_value_sats": amount,
                "utxos": [{
                    "txid": hash_to_display(&[byte + 1; 32]), "n": 0, "value_sats": amount,
                    "script_hex": script, "address": address, "height": 2201000,
                    "tx_time": 1700000000, "prev_kind": "regular"
                }]
            });
            fs::write(dir.join("wallet_utxos.json"), data.to_string()).unwrap();
        };
        let check = |expected: Option<u64>| {
            let report = dir.join("check.json");
            let output = Command::new(env!("CARGO_BIN_EXE_tri7_wallet_gui"))
                .current_dir(dir)
                .args(["--selfcheck", "--rpc", "none"])
                .arg("--state-dir")
                .arg(dir)
                .arg("--wallet")
                .arg(&path)
                .arg("--profile-dir")
                .arg(dir.join("profile"))
                .arg("--stake-dryrun")
                .arg(dir.join("dryrun.json"))
                .arg("--report")
                .arg(&report)
                .output()
                .unwrap();
            let code = if expected.is_some() { 0 } else { 1 };
            assert_eq!(
                output.status.code(),
                Some(code),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            let result: Value = serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
            fs::remove_file(report).unwrap();
            assert!(fs::read(&path).unwrap() == before);
            assert!(!dir.join("node/gui-refresh.log").exists());
            if let Some(amount) = expected {
                assert_eq!(result["result"], "OK");
                assert_eq!(result["balances"]["total_sats"], amount);
                assert_eq!(result["send"]["from"], address);
                assert_eq!(result["send"]["spend_rs_cli_bytes_equal"], true);
                assert_eq!(result["message_sign_roundtrip"], true);
                assert_eq!(result["qr_png"], true);
                assert_eq!(result["explorer"]["skipped"], true);
                assert_eq!(
                    result["explorer_rich_list"]["path"],
                    json!(dir.join("balances.json"))
                );
            } else {
                assert_eq!(result["result"], "FAIL");
                assert!(result["error"].as_str().unwrap().contains("snapshot"));
                assert!(result.get("send").is_none());
            }
        };

        tip(2201090, 0x11);
        snapshot(2201090, 0x11, 5_000_000);
        check(Some(5_000_000));
        // A new tip with no usable archive/index must not silently bless
        // the old UTXO set or sign from it.
        tip(2201091, 0x22);
        check(None);
        tip(2201090, 0x11);
        // A hashless snapshot (including legacy files without the field)
        // cannot identify the branch even at the same height.
        let dump_path = dir.join("wallet_utxos.json");
        let mut unanchored: Value =
            serde_json::from_slice(&fs::read(&dump_path).unwrap()).unwrap();
        unanchored.as_object_mut().unwrap().remove("covered_tip_hash");
        fs::write(&dump_path, unanchored.to_string()).unwrap();
        check(None);
        // Equal strings are not sufficient when neither is a block hash.
        unanchored["covered_tip_hash"] = json!("not-a-hash");
        fs::write(&dump_path, unanchored.to_string()).unwrap();
        let mut invalid_tip: Value =
            serde_json::from_slice(&fs::read(dir.join("tipstate.json")).unwrap()).unwrap();
        invalid_tip["blockhash"] = json!("not-a-hash");
        fs::write(dir.join("tipstate.json"), invalid_tip.to_string()).unwrap();
        check(None);
        snapshot(2201090, 0x11, 5_000_000);
        tip(2201090, 0x33); // Different block at the same height.
        check(None);
        tip(2201089, 0x44); // The old snapshot is now ahead of the tip.
        check(None);
        snapshot(2201089, 0x44, 7_000_000);
        check(Some(7_000_000));

        // A snapshot can legitimately lag the tip if the archive/index
        // provides the entire linked tail. Exercise actual cached offsets,
        // not just a synthetic coverage counter. These are bookkeeping
        // fixtures, never submitted to a node or represented as consensus-valid.
        snapshot(2201090, 0x11, 5_000_000);
        let tail = |amount: i64| {
            let mut block = Block {
                version: 2,
                prev_hash: [0x11; 32],
                merkle_root: [0; 32],
                time: 1700000100,
                bits: 0x207fffff,
                nonce: 0,
                vtx: vec![Tx {
                    version: 1,
                    time: 1700000100,
                    vin: vec![Vin {
                        prev_hash: [0x12; 32],
                        prev_n: 0,
                        script_sig: vec![],
                        sequence: u32::MAX,
                    }],
                    vout: vec![Vout {
                        value: amount,
                        script_pubkey: spend::script_pubkey_p2pkh(&key.pubkey),
                    }],
                    locktime: 0,
                }],
                block_sig: vec![],
            };
            block.merkle_root = block.merkle_root();
            block
        };
        let publish_tip = |block: &Block| {
            let hash = hash_to_display(&block.hash());
            let data = json!({
                "height": 2201091, "blockhash": hash, "window_base": 2201091,
                "entries": [{"hash": hash}]
            });
            fs::write(dir.join("tipstate.json"), data.to_string()).unwrap();
        };
        let publish_archive = |block: &Block| {
            let archive = dir.join("blk0001.dat");
            let body = block.serialize();
            let mut frame = tri7_core::p2p::MAGIC.to_vec();
            frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
            frame.extend_from_slice(&body);
            fs::write(&archive, &frame).unwrap();
            let oracle = BuildOracle {
                base: 2201091,
                hashes: vec![block.hash()],
                tip: 2201091,
            };
            let build = build_index(&archive, Some(&oracle), &|_| {}).unwrap();
            assert!(build.heights_ok);
            save_caches(&dir.join("index"), &build, frame.len() as u64, Some(&oracle)).unwrap();
        };
        let first = tail(4_000_000);
        publish_archive(&first);
        publish_tip(&first);
        check(Some(4_000_000));
        let replacement = tail(3_000_000);
        // Same heights and same archive length: the old cache still parses,
        // but its final block hash is no longer the tip's hash.
        publish_tip(&replacement);
        check(None);
        publish_archive(&replacement);
        check(Some(3_000_000));
    }
}
