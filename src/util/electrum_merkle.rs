use crate::chain::{BlockHash, Txid};
use crate::errors::*;
use crate::new_index::ChainQuery;
use bitcoin::hashes::{sha256d::Hash as Sha256dHash, Hash};

pub fn get_tx_merkle_proof(
    chain: &ChainQuery,
    tx_hash: &Txid,
    block_hash: &BlockHash,
) -> Result<(Vec<Sha256dHash>, usize)> {
    let txids = chain
        .get_block_txids(block_hash)
        .chain_err(|| format!("missing block txids for #{}", block_hash))?;
    let pos = txids
        .iter()
        .position(|txid| txid == tx_hash)
        .chain_err(|| format!("missing txid {}", tx_hash))?;
    let txids = txids.into_iter().map(Sha256dHash::from).collect();

    let (branch, _root) = create_merkle_branch_and_root(txids, pos);
    Ok((branch, pos))
}

pub fn get_header_merkle_proof(
    chain: &ChainQuery,
    height: usize,
    cp_height: usize,
) -> Result<(Vec<Sha256dHash>, Sha256dHash)> {
    if cp_height < height {
        bail!("cp_height #{} < height #{}", cp_height, height);
    }

    let headers = chain.header_snapshot();
    if cp_height >= headers.len() {
        let best = headers.len().saturating_sub(1);
        bail!("cp_height #{} above best block height #{}", cp_height, best);
    }

    chain.header_proofs.proof(height, cp_height, move |h| {
        Sha256dHash::from(*headers.header_by_height(h).unwrap().hash())
    })
}

// One tree per chain, shared by both header methods and all connections.
#[derive(Default)]
pub(crate) struct HeaderProofCache(std::sync::Mutex<Vec<Vec<Sha256dHash>>>);

impl HeaderProofCache {
    fn proof(
        &self,
        mut height: usize,
        cp: usize,
        hash_at: impl Fn(usize) -> Sha256dHash,
    ) -> Result<(Vec<Sha256dHash>, Sha256dHash)> {
        let mut levels = self.0.try_lock().map_err(|_| ErrorKind::HeaderProofBusy)?;
        // The checkpoint hash changes on a reorg even when the height stays the same.
        let hit = levels
            .first()
            .is_some_and(|v| v.len() == cp + 1 && v[cp] == hash_at(cp));
        if !hit {
            levels.clear();
            levels.push((0..=cp).map(&hash_at).collect());
            drop(hash_at); // Release the header snapshot before hashing.
            while let Some(row) = levels.last().filter(|v| v.len() > 1) {
                let next = row
                    .chunks(2)
                    .map(|pair| merklize(pair[0], *pair.last().unwrap()))
                    .collect();
                levels.push(next);
            }
        }
        let mut branch = Vec::new();
        for row in &levels[..levels.len() - 1] {
            branch.push(row[(height ^ 1).min(row.len() - 1)]);
            height /= 2;
        }
        Ok((branch, levels.last().unwrap()[0]))
    }
}

#[test]
fn checkpoint_proofs_match_uncached_branches() {
    let cache = HeaderProofCache::default();
    let mut hashes: Vec<_> = (0..7).map(|i| Sha256dHash::hash(&[i])).collect();
    for cp in [0, 1, 6, 3, 3] {
        hashes[cp] = Sha256dHash::hash(&hashes[cp][..]);
        for height in 0..=cp {
            let expected = create_merkle_branch_and_root(hashes[..=cp].to_vec(), height);
            let lookup = |i| {
                assert!(height == 0 || i == cp);
                hashes[i]
            };
            assert_eq!(cache.proof(height, cp, lookup).unwrap(), expected);
        }
    }
    let _busy = cache.0.lock().unwrap();
    let err = cache.proof(0, 1, |_| unreachable!()).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::HeaderProofBusy));
}

pub fn get_id_from_pos(
    chain: &ChainQuery,
    height: usize,
    tx_pos: usize,
    want_merkle: bool,
) -> Result<(Txid, Vec<Sha256dHash>)> {
    let header_hash = chain
        .hash_by_height(height)
        .chain_err(|| format!("missing block #{}", height))?;

    let txids = chain
        .get_block_txids(&header_hash)
        .chain_err(|| format!("missing block txids #{}", height))?;

    let txid = *txids
        .get(tx_pos)
        .chain_err(|| format!("No tx in position #{} in block #{}", tx_pos, height))?;

    let txids = txids.into_iter().map(Sha256dHash::from).collect();

    let branch = if want_merkle {
        create_merkle_branch_and_root(txids, tx_pos).0
    } else {
        vec![]
    };
    Ok((txid, branch))
}

fn merklize(left: Sha256dHash, right: Sha256dHash) -> Sha256dHash {
    let data = [&left[..], &right[..]].concat();
    Sha256dHash::hash(&data)
}

fn create_merkle_branch_and_root(
    mut hashes: Vec<Sha256dHash>,
    mut index: usize,
) -> (Vec<Sha256dHash>, Sha256dHash) {
    let mut merkle = vec![];
    while hashes.len() > 1 {
        if hashes.len() % 2 != 0 {
            let last = *hashes.last().unwrap();
            hashes.push(last);
        }
        index = if index % 2 == 0 { index + 1 } else { index - 1 };
        merkle.push(hashes[index]);
        index /= 2;
        hashes = hashes
            .chunks(2)
            .map(|pair| merklize(pair[0], pair[1]))
            .collect()
    }
    (merkle, hashes[0])
}
