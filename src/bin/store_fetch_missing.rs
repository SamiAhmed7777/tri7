//! Fetch-and-verify the block bodies a tri7 store is missing.
//!
//! A node whose store lost its tail (an interrupted append) cannot
//! migrate its legacy tipstate: the migration rebuilds maturity evidence
//! from the block BODIES, and the bodies for the missing heights are
//! gone. The node's own gap-fill path can fetch them, but its append
//! failed on a stale index offset.
//!
//! This tool does the whole job, and it verifies with the CHAIN, not with
//! a heuristic:
//!
//!   1. it reads the tipstate window - the heights and the block hash
//!      each one MUST have,
//!   2. it reads the fetched bodies (dumped by a peer node's RPC, in the
//!      store's own frame format),
//!   3. for each body it computes Hash9 over the 80-byte header and
//!      CHECKS IT AGAINST THE TIPSTATE'S HASH for that height. A body
//!      whose hash is not the one the tipstate names is REFUSED - a peer
//!      cannot inject a block,
//!   4. it checks the body CHAINS: body.prev_hash must equal the
//!      tipstate's hash for height-1,
//!   5. it checks the body's merkle root against its own transactions
//!      (the same witness store_ambiguity_fix uses),
//!   6. only then does it append the verified bodies.
//!
//! Usage: store_fetch_missing <blk.dat> <tipstate.json> <frames_file> [out.dat]
//!
//! With an <out.dat> the verified store is written there and the input is
//! left alone.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use tri7_core::legacy::{hash9, Block, Reader};

const FRAME_MAGIC: u32 = 0x0522_3570;
const FRAME_HDR: usize = 8;
const HEADER_LEN: usize = 80;

fn read_frames(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut r = BufReader::with_capacity(1 << 20, file);
    let mut out = Vec::new();
    loop {
        let mut hdr = [0u8; FRAME_HDR];
        match r.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(_) => break,
        }
        let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        if magic != FRAME_MAGIC {
            return Err(format!("bad frame magic {magic:08x} in {}", path.display()));
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body)
            .map_err(|e| format!("truncated body: {e}"))?;
        out.push(body);
    }
    Ok(out)
}

/// The tipstate's (height, block hash) pairs, in the DISPLAY hash order
/// the file uses.
fn read_window(path: &Path) -> Result<Vec<(u64, String)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read tipstate: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("tipstate: {e}"))?;
    let base = v.get("window_base").and_then(|x| x.as_u64()).unwrap_or(0);
    let mut out = Vec::new();
    if let Some(ents) = v.get("entries").and_then(|x| x.as_array()) {
        for (i, e) in ents.iter().enumerate() {
            let h = e.get("height").and_then(|x| x.as_u64()).unwrap_or(base + i as u64);
            let hash = e
                .get("hash")
                .and_then(|x| x.as_str())
                .ok_or_else(|| "a tipstate entry has no hash".to_string())?;
            out.push((h, hash.to_string()));
        }
    }
    Ok(out)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 || args.len() > 5 {
        eprintln!("usage: store_fetch_missing <blk.dat> <tipstate.json> <frames_file> [out.dat]");
        std::process::exit(2);
    }
    let blk = Path::new(&args[1]);
    let ts_path = Path::new(&args[2]);
    let frames_path = Path::new(&args[3]);
    let out_path = args.get(4).map(Path::new);

    let window = read_window(ts_path).unwrap_or_else(|e| {
        eprintln!("store_fetch_missing: {e}");
        std::process::exit(1);
    });
    println!(
        "store_fetch_missing: the window has {} heights ({}..{})",
        window.len(),
        window.first().map(|w| w.0).unwrap_or(0),
        window.last().map(|w| w.0).unwrap_or(0)
    );

    // the hash the tipstate names for each height, in DISPLAY order
    let want: HashMap<String, u64> = window
        .iter()
        .map(|(h, hash)| (hash.clone(), *h))
        .collect();
    // and the hash of each height, so the chain can be checked
    let by_height: HashMap<u64, String> = window.iter().cloned().collect();

    let bodies = read_frames(frames_path).unwrap_or_else(|e| {
        eprintln!("store_fetch_missing: {e}");
        std::process::exit(1);
    });
    println!("store_fetch_missing: {} fetched bodies", bodies.len());

    // ---- the existing store: its block hashes, so we know what we hold ----
    let mut store_hashes: std::collections::HashSet<[u8; 32]> = std::collections::HashSet::new();
    let mut store_size = 0u64;
    {
        let file = File::open(blk).unwrap_or_else(|e| {
            eprintln!("store_fetch_missing: open {}: {e}", blk.display());
            std::process::exit(1);
        });
        let mut r = BufReader::with_capacity(1 << 20, file);
        let mut off = 0u64;
        loop {
            let mut hdr = [0u8; FRAME_HDR];
            match r.read_exact(&mut hdr) {
                Ok(()) => {}
                Err(_) => break,
            }
            let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
            if magic != FRAME_MAGIC {
                eprintln!("store_fetch_missing: the store has a bad magic at {off}");
                std::process::exit(1);
            }
            let mut body = vec![0u8; len];
            r.read_exact(&mut body).unwrap();
            store_hashes.insert(hash9(&body[..HEADER_LEN]));
            off += (FRAME_HDR + len) as u64;
        }
        store_size = off;
    }
    println!(
        "store_fetch_missing: the store holds {} block hashes ({store_size} bytes)",
        store_hashes.len()
    );

    // ---- verify every fetched body against the tipstate ----
    let mut verified: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut refused = 0usize;
    for body in bodies.iter() {
        if body.len() < HEADER_LEN {
            refused += 1;
            continue;
        }
        let h = hash9(&body[..HEADER_LEN]);
        let disp = tri7_core::p2p::internal_to_display(&h);

        // (3) the tipstate must name this hash, at some height
        let Some(&height) = want.get(&disp) else {
            println!("  refused: {disp} is not in the tipstate window");
            refused += 1;
            continue;
        };

        // (5) the body's own merkle witness: its transactions must hash to
        // the merkleroot in its header
        let mut reader = Reader::new(&body[..]);
        match Block::read(&mut reader) {
            Ok(block) => {
                if reader.expect_done().is_err() || block.merkle_root() != block.merkle_root {
                    println!("  refused: h{height} {disp} — the merkle witness disagrees");
                    refused += 1;
                    continue;
                }
                // (4) the chain: the body's prev must be the hash the
                // tipstate names for height-1
                if height > 0 {
                    let prev_disp = tri7_core::p2p::internal_to_display(&block.prev_hash);
                    match by_height.get(&(height - 1)) {
                        Some(want_prev) if *want_prev == prev_disp => {}
                        Some(want_prev) => {
                            println!(
                                "  refused: h{height} {disp} — the prev is {prev_disp}, the tipstate \
                                 names {want_prev}"
                            );
                            refused += 1;
                            continue;
                        }
                        None => {
                            println!("  refused: h{height} — the tipstate has no h{}", height - 1);
                            refused += 1;
                            continue;
                        }
                    }
                }
            }
            Err(e) => {
                println!("  refused: h{height} {disp} — the body does not parse: {e}");
                refused += 1;
                continue;
            }
        }

        if store_hashes.contains(&h) {
            println!("  h{height} {disp}: already in the store - skipped");
            continue;
        }
        store_hashes.insert(h);
        verified.push((height, body.clone()));
    }
    verified.sort_by_key(|(h, _)| *h);
    println!(
        "store_fetch_missing: {} verified, {refused} refused",
        verified.len()
    );

    // ---- write the store with the verified bodies appended ----
    let dst: &Path = out_path.unwrap_or(blk);
    {
        let mut src = File::open(blk).expect("open the store");
        let out = File::create(dst).unwrap_or_else(|e| {
            eprintln!("store_fetch_missing: create {}: {e}", dst.display());
            std::process::exit(1);
        });
        let mut w = BufWriter::with_capacity(1 << 20, out);
        std::io::copy(&mut src, &mut w).expect("copy the store");
        for (_, body) in verified.iter() {
            w.write_all(&FRAME_MAGIC.to_le_bytes()).unwrap();
            w.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
            w.write_all(body).unwrap();
        }
        w.flush().unwrap();
    }

    // ---- verify the result ----
    {
        let mut n = 0usize;
        let mut hashes: std::collections::HashSet<[u8; 32]> = std::collections::HashSet::new();
        let mut dup = 0usize;
        let file = File::open(dst).expect("reopen the output");
        let mut r = BufReader::with_capacity(1 << 20, file);
        loop {
            let mut hdr = [0u8; FRAME_HDR];
            if r.read_exact(&mut hdr).is_err() {
                break;
            }
            let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
            if magic != FRAME_MAGIC {
                eprintln!("store_fetch_missing: the OUTPUT has a bad magic");
                std::process::exit(1);
            }
            let mut body = vec![0u8; len];
            r.read_exact(&mut body).expect("the output is truncated");
            if !hashes.insert(hash9(&body[..HEADER_LEN])) {
                dup += 1;
            }
            n += 1;
        }
        println!(
            "store_fetch_missing: wrote {n} frames to {} ({dup} duplicate hashes)",
            dst.display()
        );
        if dup > 0 {
            eprintln!("store_fetch_missing: the output still has {dup} duplicate hashes");
            std::process::exit(1);
        }
    }
    let _ = SeekFrom::Start(0);
    let _ = std::io::Seek::seek(&mut File::open(blk).unwrap(), SeekFrom::Start(0));
}
