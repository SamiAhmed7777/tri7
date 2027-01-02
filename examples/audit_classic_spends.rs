//! Read-only forensic pass over a frozen Classic blk0001.dat.
//! No node, wallet, database, networking, branch selection or acceptance logic.
//! Supply independently verified genesis, height and tip in display order.
use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom, Write},
};
use tri7_core::{
    blockindex::FRAME_MAGIC,
    legacy::{hash9, hash_to_display as show, Block, Hash, Reader},
    p2p::display_to_internal,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn scan<R: Read + Seek, W: Write>(
    mut file: R,
    genesis: Hash,
    height: u32,
    tip: Hash,
    mut out: W,
) -> Result<usize> {
    let size = file.seek(SeekFrom::End(0))?;
    file.rewind()?;
    let mut frames = HashMap::new();
    let mut offset = 0;
    while offset < size {
        let mut envelope = [0; 8];
        file.read_exact(&mut envelope)?;
        if envelope == [0; 8] {
            let mut chunk = [0; 8192];
            loop {
                let n = file.read(&mut chunk)?;
                if n == 0 {
                    break;
                }
                if chunk[..n].iter().any(|x| *x != 0) {
                    return Err("nonzero data after padding".into());
                }
            }
            break;
        }
        let length = u32::from_le_bytes(envelope[4..].try_into()?) as usize;
        if envelope[..4] != FRAME_MAGIC.to_le_bytes() || !(81..=32 * 1024 * 1024).contains(&length)
        {
            return Err(format!("invalid frame at {offset}").into());
        }
        let mut raw = vec![0; length];
        file.read_exact(&mut raw)?;
        let hash = hash9(&raw[..80]);
        let parent: Hash = raw[4..36].try_into()?;
        if let Some((_, old, n)) = frames.insert(hash, (parent, offset + 8, length)) {
            if n != length {
                return Err("conflicting body lengths".into());
            }
            file.seek(SeekFrom::Start(old))?;
            let mut prior = vec![0; n];
            file.read_exact(&mut prior)?;
            if prior != raw {
                return Err("conflicting bodies for same header".into());
            }
            file.seek(SeekFrom::Start(offset + 8 + length as u64))?;
        }
        offset += 8 + length as u64;
    }
    if height as usize > frames.len() {
        return Err("height exceeds frame count".into());
    }
    let mut branch = Vec::new();
    let mut cursor = tip;
    for h in (1..=height).rev() {
        let (parent, pos, n) = frames
            .remove(&cursor)
            .ok_or_else(|| format!("missing ancestor at {h}"))?;
        branch.push((h, cursor, pos, n));
        cursor = parent;
    }
    if cursor != genesis {
        return Err("genesis mismatch".into());
    }
    drop(frames);
    // (origin height, first spending height, transaction position, input position).
    // Keep spent records to distinguish a repeat from a never-created outpoint.
    let mut ledger: HashMap<(Hash, u32), (u32, u32, usize, usize)> = HashMap::new();
    let mut missing = 0;
    writeln!(out,"height,block_hash,tx_position,txid,vin,origin_txid,vout,origin_height,prior_height,prior_tx_position,prior_vin,reason")?;
    for &(h, hash, pos, n) in branch.iter().rev() {
        file.seek(SeekFrom::Start(pos))?;
        let mut raw = vec![0; n];
        file.read_exact(&mut raw)?;
        let mut r = Reader::new(&raw);
        let b = Block::read(&mut r)?;
        r.expect_done()?;
        if b.hash() != hash
            || b.vtx.is_empty()
            || b.merkle_root() != b.merkle_root
            || b.serialize() != raw
        {
            return Err(format!("body verification failed at {h}").into());
        }
        for (j, t) in b.vtx.iter().enumerate() {
            let id = t.hash();
            let generation =
                t.vin.len() == 1 && t.vin[0].prev_hash == [0; 32] && t.vin[0].prev_n == u32::MAX;
            if generation != (j == 0) || t.vin.is_empty() {
                return Err(format!("unexpected generation layout at {h}:{j}").into());
            }
            if !generation {
                for (i, v) in t.vin.iter().enumerate() {
                    let key = (v.prev_hash, v.prev_n);
                    let prior = match ledger.get_mut(&key) {
                        Some(state) if state.1 == 0 => {
                            *state = (state.0, h, j, i);
                            continue;
                        }
                        Some(&mut (a, p, q, k)) => format!("{a},{p},{q},{k},already_spent"),
                        None => ",,,,origin_absent".to_string(),
                    };
                    missing += 1;
                    writeln!(
                        out,
                        "{h},{},{j},{},{i},{},{},{}",
                        show(&hash),
                        show(&id),
                        show(&key.0),
                        key.1,
                        prior
                    )?;
                }
            }
            for (k, o) in t.vout.iter().enumerate() {
                if o.value == 0 && o.script_pubkey.is_empty() {
                    continue;
                }
                if let Some(old) = ledger.insert((id, k as u32), (h, 0, 0, 0)) {
                    eprintln!(
                        "recreated output {}:{k} at {h}, original height {}",
                        show(&id),
                        old.0
                    );
                }
            }
        }
    }
    out.flush()?;
    Ok(missing)
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 5 {
        return Err("usage: audit_classic_spends FILE GENESIS HEIGHT TIP".into());
    }
    let count = scan(
        BufReader::new(File::open(&args[1])?),
        display_to_internal(&args[2])?,
        args[3].parse()?,
        display_to_internal(&args[4])?,
        std::io::stdout().lock(),
    )?;
    eprintln!(
        "complete through {} {}: {count} missing input occurrences",
        args[3], args[4]
    );
    if count > 0 {
        return Err("unresolved inputs; diagnostic output only".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tri7_core::{
        blockindex::encode_frame,
        legacy::{Tx, Vin, Vout},
    };
    fn block(parent: Hash, n: u32, spend: Option<Hash>) -> Block {
        let coin = Tx {
            version: 1,
            time: n,
            vin: vec![Vin {
                prev_hash: [0; 32],
                prev_n: u32::MAX,
                script_sig: vec![1],
                sequence: 0,
            }],
            vout: vec![Vout {
                value: 1,
                script_pubkey: vec![1],
            }],
            locktime: 0,
        };
        let mut b = Block {
            version: 1,
            prev_hash: parent,
            merkle_root: [0; 32],
            time: n,
            bits: 1,
            nonce: n,
            vtx: vec![coin.clone()],
            block_sig: vec![],
        };
        if let Some(id) = spend {
            let mut t = coin;
            t.vin[0].prev_hash = id;
            t.vin[0].prev_n = 0;
            b.vtx.push(t)
        }
        b.merkle_root = b.merkle_root();
        b
    }
    fn frames(bs: &[Block]) -> Cursor<Vec<u8>> {
        Cursor::new(
            bs.iter()
                .flat_map(|b| encode_frame(&b.serialize()))
                .collect(),
        )
    }
    #[test]
    fn pinned_branch_ignores_orphan_and_reordered_frames() {
        let g = [1; 32];
        let a = block(g, 1, None);
        let id = a.vtx[0].hash();
        let b = block(a.hash(), 2, Some(id));
        let c = block(b.hash(), 3, Some(id));
        let orphan = block(a.hash(), 4, Some(id));
        let mut out = Vec::new();
        let f = frames(&[c.clone(), orphan, a, b.clone()]);
        assert_eq!(scan(f.clone(), g, 2, b.hash(), Vec::new()).unwrap(), 0);
        assert_eq!(scan(f, g, 3, c.hash(), &mut out).unwrap(), 1);
        assert!(String::from_utf8(out)
            .unwrap()
            .contains(",1,2,1,0,already_spent"));
    }
    #[test]
    fn no_ten_row_cutoff() {
        let g = [1; 32];
        let mut parent = g;
        let mut bs = vec![];
        for n in 1..=58 {
            let b = block(parent, n, Some([3; 32]));
            parent = b.hash();
            bs.push(b)
        }
        let mut out = Vec::new();
        assert_eq!(scan(frames(&bs), g, 58, parent, &mut out).unwrap(), 58);
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 59);
    }
    #[test]
    fn bad_parent_merkle_and_truncation_fail() {
        let g = [1; 32];
        let mut a = block(g, 1, None);
        let mut f = frames(&[a.clone()]);
        assert!(scan(f.clone(), [9; 32], 1, a.hash(), Vec::new()).is_err());
        f.get_mut().pop();
        assert!(scan(f, g, 1, a.hash(), Vec::new()).is_err());
        a.vtx[0].time += 1;
        assert!(scan(frames(&[a.clone()]), g, 1, a.hash(), Vec::new()).is_err());
    }
}
