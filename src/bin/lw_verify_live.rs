//! lw_verify_live — verify a real transaction against the live explorer.
//!
//! The unit tests prove the logic against synthetic leaves. This proves it
//! against a real block and a real transaction served over HTTPS, which is the
//! only way to know the field names, hash byte order, and response shapes
//! actually line up.
//!
//! Usage: lw_verify_live [explorer-base-url]

use std::process::ExitCode;

use tri7_core::lw_verify::{render_verification, verify_tx_in_block, BlockView};

fn get(url: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(30))
        .build();
    match agent.get(url).call() {
        Ok(r) => r.into_string().map_err(|e| e.to_string()),
        Err(e) => Err(format!("{}", e)),
    }
}

fn json_field<'a>(v: &'a serde_json::Value, key: &str) -> Result<&'a serde_json::Value, String> {
    v.get(key)
        .ok_or_else(|| format!("response has no field '{}'", key))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base = args
        .first()
        .cloned()
        .unwrap_or_else(|| "https://blocks.cryptographic-triangles.org".to_string());
    let base = base.trim_end_matches('/').to_string();

    // 1. chain tip
    let ci_text = match get(&format!("{}/rest/chaininfo", base)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("lw_verify_live: chaininfo failed: {}", e);
            return ExitCode::from(1);
        }
    };
    let ci: serde_json::Value = match serde_json::from_str(&ci_text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("lw_verify_live: chaininfo not JSON: {}", e);
            return ExitCode::from(1);
        }
    };
    let tip = match ci.get("blocks").and_then(|b| b.as_u64()) {
        Some(t) => t,
        None => {
            eprintln!("lw_verify_live: chaininfo has no blocks field");
            return ExitCode::from(1);
        }
    };
    println!("chain tip: {}", tip);

    // 2. block at that height
    let bh_text = match get(&format!("{}/rest/blockhashbyheight/{}", base, tip)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("lw_verify_live: blockhashbyheight failed: {}", e);
            return ExitCode::from(1);
        }
    };
    // The endpoint returns either a bare quoted hash or a {"blockhash": "..."}
    // object depending on version; accept both rather than guess.
    let block_hash = {
        let t = bh_text.trim();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(t) {
            if let Some(s) = v.as_str() {
                s.to_string()
            } else if let Some(s) = v.get("blockhash").and_then(|x| x.as_str()) {
                s.to_string()
            } else {
                eprintln!("lw_verify_live: blockhashbyheight returned {}", t);
                return ExitCode::from(1);
            }
        } else {
            t.trim_matches('"').to_string()
        }
    };
    println!("block hash: {}", block_hash);

    let blk_text = match get(&format!("{}/rest/block/{}", base, block_hash)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("lw_verify_live: block fetch failed: {}", e);
            return ExitCode::from(1);
        }
    };
    let blk: serde_json::Value = match serde_json::from_str(&blk_text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("lw_verify_live: block not JSON: {}", e);
            return ExitCode::from(1);
        }
    };

    let merkle_root = match json_field(&blk, "merkleroot").and_then(|v| {
        v.as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| "merkleroot not a string".to_string())
    }) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("lw_verify_live: {}", e);
            return ExitCode::from(1);
        }
    };
    let txids: Vec<String> = match blk.get("tx").and_then(|t| t.as_array()) {
        Some(a) => a
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        None => {
            eprintln!("lw_verify_live: block has no tx array");
            return ExitCode::from(1);
        }
    };
    println!(
        "block merkle root: {}\ntx count: {}",
        merkle_root,
        txids.len()
    );
    if txids.is_empty() {
        eprintln!("lw_verify_live: no transactions to verify");
        return ExitCode::from(1);
    }

    // 3. Fetch each transaction and verify. Do up to 3 so multi-tx blocks
    //    exercise the branch rather than only the one-tx path.
    let mut ok = 0usize;
    let mut bad = 0usize;
    for (i, txid) in txids.iter().take(3).enumerate() {
        let tx_text = match get(&format!("{}/rest/tx/{}", base, txid)) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("lw_verify_live: tx {} fetch failed: {}", txid, e);
                bad += 1;
                continue;
            }
        };
        let tx: serde_json::Value = match serde_json::from_str(&tx_text) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("lw_verify_live: tx {} not JSON: {}", txid, e);
                bad += 1;
                continue;
            }
        };
        let hex = match tx.get("hex").and_then(|h| h.as_str()) {
            Some(h) => h.to_string(),
            None => {
                eprintln!("lw_verify_live: tx {} has no hex field", txid);
                bad += 1;
                continue;
            }
        };

        let view = BlockView {
            block_hash: &block_hash,
            height: tip,
            claimed_merkle_root: &merkle_root,
            txids: &txids,
            tx_hex: &hex,
            txid,
        };
        match verify_tx_in_block(&view) {
            Ok(v) => {
                println!("  [{}] {}", i, render_verification(&v));
                ok += 1;
            }
            Err(e) => {
                println!("  [{}] FAILED {}: {}", i, txid, e);
                bad += 1;
            }
        }
    }

    println!("\nverified={} failed={}", ok, bad);
    if bad == 0 && ok > 0 {
        println!("OK: live explorer data verified against the block's committed merkle root");
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
