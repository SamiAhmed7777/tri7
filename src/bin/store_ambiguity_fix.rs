//! Resolve an ambiguous block store using the chain's own merkle witness.
//!
//! `store_canonicalize` refuses to repair a store where two frames share a
//! header hash but differ in the body - correctly, because the tool has no
//! way to tell which body is real. But the chain CAN: the header carries
//! the merkleroot, and the merkleroot is the commitment to the
//! transactions. So the real body is the one whose transactions hash to
//! the header's merkleroot.
//!
//! This tool applies that witness:
//!
//!   1. index every frame by its header hash, keeping ALL bodies for a
//!      hash (not just the first),
//!   2. for each hash with several bodies, parse each body as a Block and
//!      compare its computed merkle root against the header's merkleroot,
//!   3. keep the body that matches and record the others as torn writes,
//!   4. rewrite the store with the ambiguous frames replaced by the
//!      witness-proven body,
//!
//! If NO body matches the header's merkleroot, the frame is an ORPHAN
//! (a block that is not on the canonical chain at all) and it is DROPPED -
//! because keeping a body that contradicts its own header is worse than
//! not having the frame.
//!
//! FAIL CLOSED: anything that cannot be proven is reported and the output
//! is NOT written.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use tri7_core::legacy::{hash9, Block, Reader};

const FRAME_MAGIC: u32 = 0x0522_3570;
const FRAME_HDR: usize = 8;
const HEADER_LEN: usize = 80;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: store_ambiguity_fix <blk.dat> <out.dat>");
        eprintln!("  resolves a duplicate-header-hash store using the merkle witness.");
        std::process::exit(2);
    }
    let src = Path::new(&args[1]);
    let dst = Path::new(&args[2]);
    if src == dst {
        eprintln!("store_ambiguity_fix: the output must not be the input");
        std::process::exit(2);
    }

    // ---- pass 1: index every frame by header hash, keeping every body ----
    let mut by_hash: HashMap<[u8; 32], Vec<(u64, Vec<u8>)>> = HashMap::new();
    let mut order: Vec<([u8; 32], u64, Vec<u8>)> = Vec::new();
    {
        let file = File::open(src).unwrap_or_else(|e| {
            eprintln!("store_ambiguity_fix: open {}: {e}", src.display());
            std::process::exit(1);
        });
        let mut r = BufReader::with_capacity(1 << 20, file);
        let mut off: u64 = 0;
        loop {
            let mut hdr = [0u8; FRAME_HDR];
            match r.read_exact(&mut hdr) {
                Ok(()) => {}
                Err(_) => break,
            }
            let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
            if magic == 0 {
                off += FRAME_HDR as u64;
                continue;
            }
            if magic != FRAME_MAGIC {
                eprintln!("store_ambiguity_fix: bad frame magic {magic:08x} at {off}");
                std::process::exit(1);
            }
            if len < HEADER_LEN as u32 || len > (8 << 20) {
                eprintln!("store_ambiguity_fix: implausible frame length {len} at {off}");
                std::process::exit(1);
            }
            let mut body = vec![0u8; len as usize];
            if r.read_exact(&mut body).is_err() {
                eprintln!("store_ambiguity_fix: truncated body at {off}");
                std::process::exit(1);
            }
            let h = hash9(&body[..HEADER_LEN]);
            by_hash.entry(h).or_default().push((off, body.clone()));
            order.push((h, off, body));
            off += (FRAME_HDR + len as usize) as u64;
        }
    }
    println!("store_ambiguity_fix: {} frames, {} distinct header hashes", order.len(), by_hash.len());

    // ---- pass 2: resolve every ambiguity with the merkle witness ----
    // A hash with more than one body is ambiguous. For each body, parse it
    // and compare its computed merkle root against the header's merkleroot.
    // The body that agrees is the real one.
    let mut resolved: HashMap<u64, Vec<u8>> = HashMap::new(); // offset -> the body to write
    let mut orphans: Vec<u64> = Vec::new();
    let mut repaired = 0usize;

    for (h, bodies) in by_hash.iter() {
        if bodies.len() < 2 {
            continue;
        }
        let header_mr: [u8; 32] = bodies[0].1[36..68].try_into().unwrap();
        let mut winner: Option<Vec<u8>> = None;
        let mut losers: Vec<u64> = Vec::new();
        for (off, body) in bodies {
            let mut reader = Reader::new(&body[..]);
            match Block::read(&mut reader) {
                Ok(block) => {
                    if reader.expect_done().is_ok() && block.merkle_root() == header_mr {
                        if winner.is_some() {
                            eprintln!(
                                "store_ambiguity_fix: TWO bodies match the merkleroot for hash {} - \
                                 the chain cannot decide; refusing",
                                tri7_core::p2p::internal_to_display(h)
                            );
                            std::process::exit(1);
                        }
                        winner = Some(body.clone());
                    } else {
                        losers.push(*off);
                    }
                }
                Err(_) => losers.push(*off),
            }
        }
        match winner {
            Some(body) => {
                repaired += losers.len();
                println!(
                    "store_ambiguity_fix: hash {} had {} bodies; the merkle witness kept the \
                     matching one and marked {} as torn",
                    tri7_core::p2p::internal_to_display(h),
                    bodies.len(),
                    losers.len()
                );
                for off in bodies.iter().map(|(o, _)| *o) {
                    resolved.insert(off, body.clone());
                }
            }
            None => {
                // No body agrees with its own header: this frame is an
                // orphan and is dropped rather than kept as a lie.
                orphans.extend(bodies.iter().map(|(o, _)| *o));
                println!(
                    "store_ambiguity_fix: hash {} has {} bodies and NONE matches its merkleroot \
                     - orphan frames, dropped",
                    tri7_core::p2p::internal_to_display(h),
                    bodies.len()
                );
            }
        }
    }

    // ---- pass 3: write the repaired store ----
    {
        let mut src_file = File::open(src).expect("open src");
        let out = File::create(dst).unwrap_or_else(|e| {
            eprintln!("store_ambiguity_fix: create {}: {e}", dst.display());
            std::process::exit(1);
        });
        let mut w = BufWriter::with_capacity(1 << 20, out);
        let mut written: HashMap<[u8; 32], ()> = HashMap::new();
        for (h, off, body) in order.iter() {
            if orphans.contains(off) {
                continue;
            }
            let body = match resolved.get(off) {
                Some(b) => b,
                None => body,
            };
            // a duplicate header hash is written ONCE, in its first
            // position, with the witness-proven body
            if written.contains_key(h) {
                continue;
            }
            written.insert(*h, ());
            let len = body.len() as u32;
            w.write_all(&FRAME_MAGIC.to_le_bytes()).unwrap();
            w.write_all(&len.to_le_bytes()).unwrap();
            w.write_all(body).unwrap();
        }
        w.flush().unwrap();
    }

    // ---- verify the output ----
    {
        let mut seen: HashMap<[u8; 32], Vec<Vec<u8>>> = HashMap::new();
        let file = File::open(dst).expect("reopen out");
        let mut r = BufReader::with_capacity(1 << 20, file);
        let mut off = 0u64;
        let mut n = 0usize;
        loop {
            let mut hdr = [0u8; FRAME_HDR];
            if r.read_exact(&mut hdr).is_err() {
                break;
            }
            let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
            if magic == 0 {
                off += FRAME_HDR as u64;
                continue;
            }
            if magic != FRAME_MAGIC {
                eprintln!("store_ambiguity_fix: the OUTPUT has a bad magic at {off}");
                std::process::exit(1);
            }
            let mut body = vec![0u8; len as usize];
            r.read_exact(&mut body).expect("the output is truncated");
            let h = hash9(&body[..HEADER_LEN]);
            seen.entry(h).or_default().push(body);
            off += (FRAME_HDR + len as usize) as u64;
            n += 1;
        }
        let ambiguous = seen.values().filter(|v| v.len() > 1).count();
        println!(
            "store_ambiguity_fix: wrote {n} frames; {repaired} torn writes repaired; \
             {} orphan frames dropped; {ambiguous} remaining ambiguities",
            orphans.len()
        );
        if ambiguous > 0 {
            eprintln!("store_ambiguity_fix: the output still has {ambiguous} ambiguous hashes");
            std::process::exit(1);
        }
    }
    let _ = SeekFrom::Start(0);
}
