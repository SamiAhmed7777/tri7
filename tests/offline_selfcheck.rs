//! Exercise the actual CLI across process boundaries. Public BIP39 test data only.
use serde_json::{json, Value};
use std::{fs, process::Command};
use tri7_core::{legacy::hash_to_display, spend, wallet};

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
            assert_eq!(output.status.code(), Some(code));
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
        tip(2201090, 0x33); // Different block at the same height.
        check(None);
        tip(2201089, 0x44); // The old snapshot is now ahead of the tip.
        check(None);
        snapshot(2201089, 0x44, 7_000_000);
        check(Some(7_000_000));
    }
}
