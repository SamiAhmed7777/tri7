//! Public synthetic address-index rows only; no node, keys or network.
use rusqlite::Connection;
use tri7_core::{
    address,
    addrindex::{self as ix, BlockTx, BlockTxs, CanonicalChain},
};

type Block = ([u8; 32], BlockTxs);

struct Chain {
    blocks: Vec<Block>,
    missing_body: Option<u64>,
}

impl CanonicalChain for Chain {
    fn base(&self) -> u64 {
        1
    }

    fn tip(&self) -> u64 {
        self.blocks.len() as u64
    }

    fn hash_at(&self, height: u64) -> Option<[u8; 32]> {
        self.blocks.get(height.checked_sub(1)? as usize).map(|b| b.0)
    }

    fn block(&self, height: u64) -> Option<BlockTxs> {
        if self.missing_body == Some(height) {
            return None;
        }
        self.blocks
            .get(height.checked_sub(1)? as usize)
            .map(|b| b.1.clone())
    }

    fn tx_height(&self, txid: &[u8; 32]) -> Result<Option<u64>, String> {
        Ok(self
            .blocks
            .iter()
            .position(|(_, txs)| txs.iter().any(|(id, _, _)| id.as_slice() == &txid[..]))
            .map(|i| i as u64 + 1))
    }
}

fn script() -> Vec<u8> {
    let mut s = vec![0x76, 0xa9, 0x14];
    s.extend_from_slice(&[0xa1; 20]);
    s.extend_from_slice(&[0x88, 0xac]);
    s
}

fn tx(tag: u8, values: &[i64], spent: &[(u8, u32)]) -> BlockTx {
    (
        vec![tag; 32],
        values
            .iter()
            .enumerate()
            .map(|(i, value)| (i as u32, *value, script()))
            .collect(),
        spent.iter().map(|(tag, n)| (vec![*tag; 32], *n)).collect(),
    )
}

fn coins(c: &Connection, addresses: &[String]) -> Vec<([u8; 32], u32, i64, u64)> {
    let mut rows: Vec<_> = ix::utxos(c, addresses)
        .unwrap()
        .into_iter()
        .map(|r| (r.txid, r.n, r.value, r.height))
        .collect();
    rows.sort_unstable();
    rows
}

#[test]
fn address_index_reopen_failed_reorg_and_repaired_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let dest = address::script_to_dest(&script()).unwrap();
    let addresses = vec![address::payload_to_address(&dest.payload())];

    let common = ([1; 32], vec![tx(10, &[1_000_000, 2_000_000], &[])]);
    let losing = [
        common.clone(),
        ([2; 32], vec![tx(20, &[900_000], &[(10, 0)])]),
        ([3; 32], vec![tx(30, &[1_900_000], &[(10, 1)])]),
    ];
    let mut chain = Chain {
        blocks: vec![
            common,
            ([4; 32], vec![tx(40, &[500_000], &[])]),
            ([5; 32], vec![tx(50, &[1_700_000], &[(10, 1)])]),
        ],
        missing_body: None,
    };
    let losing_coins = vec![([20; 32], 0, 900_000, 2), ([30; 32], 0, 1_900_000, 3)];
    let winning_coins = vec![
        ([10; 32], 0, 1_000_000, 1),
        ([40; 32], 0, 500_000, 2),
        ([50; 32], 0, 1_700_000, 3),
    ];

    // Commit the losing branch to the real disposable database; close it.
    {
        let (mut c, height) = ix::begin(dir.path()).unwrap();
        assert_eq!(height, 0);
        let t = c.transaction().unwrap();
        for (i, (hash, txs)) in losing.iter().enumerate() {
            ix::apply_block(&t, i as u64 + 1, hash, txs).unwrap();
        }
        ix::finish(&t, 3).unwrap();
        ix::set_tip_hash(&t, &[3; 32]).unwrap();
        ix::set_complete(&t, true).unwrap();
        t.commit().unwrap();
    }

    // First restart: the new branch cannot be read completely. The audit
    // must refuse, not publish partial rows or prove the stale tip.
    {
        let (mut c, height) = ix::begin(dir.path()).unwrap();
        assert_eq!(height, 3);
        assert_eq!(coins(&c, &addresses), losing_coins);
        assert!(!ix::authority(ix::facts(&c), 3, chain.hash_at(3)).authoritative);
        chain.missing_body = Some(3);
        assert!(ix::verify_and_repair(&mut c, &chain).is_err());
    }

    // Reopen again and confirm that the failed audit left every row intact.
    {
        let (mut c, height) = ix::begin(dir.path()).unwrap();
        assert_eq!(height, 3);
        assert_eq!(ix::index_tip_hash(&c), Some([3; 32]));
        assert_eq!(ix::block_at(&c, 2).unwrap(), Some([2; 32]));
        assert_eq!(ix::block_at(&c, 3).unwrap(), Some([3; 32]));
        assert_eq!(coins(&c, &addresses), losing_coins);
        assert_eq!(ix::balance(&c, &addresses).unwrap(), (2_800_000, 5_800_000));
        assert_eq!(ix::txids(&c, &addresses).unwrap(), vec![[10; 32], [20; 32], [30; 32]]);

        chain.missing_body = None;
        let report = ix::verify_and_repair(&mut c, &chain).unwrap();
        assert!(!report.clean);
        assert_eq!(report.bad_from, 2);
        assert_eq!(report.phantom_outputs, 2);
        assert_eq!(report.blocks_reapplied, 2);
        assert_eq!(coins(&c, &addresses), winning_coins);
        // verify_and_repair repairs rows; the builder separately stamps the
        // verified coverage tip. Until then the old stamp must fail closed.
        assert!(!ix::authority(ix::facts(&c), 3, chain.hash_at(3)).authoritative);
        ix::set_tip_hash(&c, &chain.hash_at(3).unwrap()).unwrap();
    }

    // Final restart: only canonical outputs and history survive, the
    // previously orphan-spent coin is restored, and another audit is clean.
    {
        let (mut c, height) = ix::begin(dir.path()).unwrap();
        assert_eq!(height, 3);
        assert_eq!(ix::block_at(&c, 2).unwrap(), Some([4; 32]));
        assert_eq!(ix::block_at(&c, 3).unwrap(), Some([5; 32]));
        assert_eq!(ix::index_tip_hash(&c), Some([5; 32]));
        assert!(ix::authority(ix::facts(&c), 3, chain.hash_at(3)).authoritative);
        assert_eq!(coins(&c, &addresses), winning_coins);
        assert_eq!(ix::balance(&c, &addresses).unwrap(), (3_200_000, 5_200_000));
        assert_eq!(ix::txids(&c, &addresses).unwrap(), vec![[10; 32], [40; 32], [50; 32]]);
        assert!(ix::verify_and_repair(&mut c, &chain).unwrap().clean);
        assert_eq!(coins(&c, &addresses), winning_coins);
    }
}
