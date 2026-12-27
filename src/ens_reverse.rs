//! Wallet-local ENS reverse records (Option A).
//!
//! Why this exists: the ENS reverse-record mechanism is EVM-only. The
//! reverse registrars are deployed on Ethereum Mainnet and EVM L2s, and
//! the reverse namespace is `<hex(evm-address)>.addr.reverse`. A TRI
//! address has no EVM counterpart, so there is no ENS reverse namespace it
//! can claim. (EIP-181: "Anyone can configure a name to resolve to an
//! address, regardless of ownership of that address. Reverse records allow
//! the owner of an address to claim a name as authoritative for that
//! address." — the claim is made in the reverse registrar of the chain
//! the address belongs to.)
//!
//! So the wallet keeps its OWN name records, in the wallet's existing
//! address-book store, and applies the same discipline the ENS reverse
//! registrar applies:
//!
//! * A name record may only be stored against an address the wallet HOLDS.
//! * A stored name is only ever RETURNED after it forward-resolves to that
//!   same address. The ENS docs are explicit that a reverse record alone
//!   is not enough: "After retrieving a name from reverse resolution, you
//!   must verify it by performing a forward resolution on that name to
//!   confirm it still resolves to the original address."
//!
//! The consequence the owner asked for falls out structurally: the set of
//! names the wallet can reverse-lookup is exactly the set it stores, and
//! it can only store a name against an address it holds. A caller cannot
//! make the wallet reverse-lookup an address it does not hold — the
//! refusal happens locally, BEFORE any resolver query, so nothing leaks.
use crate::ens_resolver::{self, Bridge, Candidate};

/// The addresses the wallet holds.
///
/// A keypool address counts as held: its key row exists and it has not
/// been handed out, so it is a real wallet address. An address that is
/// merely in the address book (someone else's address we labelled) is NOT
/// held.
pub fn held_addresses(keys: &crate::wallet::WalletKeys) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in &keys.keys {
        if !k.address.is_empty() {
            out.push(k.address.clone());
        }
    }
    for p in &keys.keypool {
        if !p.address.is_empty() {
            out.push(p.address.clone());
        }
    }
    out
}

/// The wallet's own name record for an address, if it has one.
pub fn stored_name(keys: &crate::wallet::WalletKeys, address: &str) -> Option<String> {
    keys.names
        .iter()
        .find(|(a, _)| a == address)
        .map(|(_, label)| label.clone())
        .filter(|label| ens_resolver::canonical(label).is_some())
}

/// Store a name for an address the wallet holds.
///
/// Fails when the address is not held, when the name is not canonical, or
/// when the name does not forward-resolve to that address. The last check
/// is what makes the stored record meaningful: a name that does not
/// resolve to the address it is stored against is never stored, so it can
/// never be returned later.
pub fn set_name(
    keys: &crate::wallet::WalletKeys,
    handle: &mut crate::wallet::WalletHandle,
    address: &str,
    name: &str,
    bridge: &Bridge,
) -> Result<(), String> {
    let held = held_addresses(keys);
    if !held.iter().any(|a| a == address) {
        return Err("That address is not held by this wallet.".into());
    }
    let canonical_name = ens_resolver::canonical(name).ok_or("Not a valid ENS name.")?;
    // Forward-check BEFORE storing. This is the same check `lookup` makes
    // on the way out; doing it here too means a bad name never reaches
    // the store in the first place.
    let c = ens_resolver::resolve(bridge, &canonical_name)?;
    if c.address != address {
        return Err("That ENS name does not resolve to that address.".into());
    }
    // One name, one address. Storing the same name against a second
    // address would make the reverse lookup ambiguous: which of the two
    // is the name's owner? The store is keyed by address, so nothing
    // upstream would catch it.
    if let Some((other, _)) = keys
        .names
        .iter()
        .find(|(a, l)| l == &canonical_name && a != address)
    {
        return Err(format!(
            "That ENS name is already stored for {other}."
        ));
    }
    // The store is the wallet's address book: the label of an address is
    // the name. Legacy-compatible, address-keyed, no new row type.
    handle.set_label(address, &canonical_name)
}

/// The result of a reverse lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReverseMatch {
    pub address: String,
    pub name: String,
}

/// Reverse-lookup an address: the name the wallet holds for it.
///
/// The order matters, and it is the whole point:
///
/// 1. Is the address held? If NOT, refuse — and make NO resolver query,
///    so nothing about addresses the wallet does not hold ever leaves the
///    machine.
/// 2. Is there a stored name for it? If not, there is nothing to return.
/// 3. Forward-resolve that name and confirm it still resolves to THIS
///    address. A record that changed, or that never matched, is not
///    returned.
pub fn lookup(
    keys: &crate::wallet::WalletKeys,
    address: &str,
    bridge: &Bridge,
) -> Result<ReverseMatch, String> {
    lookup_with(keys, address, |name| ens_resolver::resolve(bridge, name))
}

/// Reverse lookup through an injected resolver. The held-address refusal and
/// the mandatory forward check are the same for the bridge and the daemon's
/// RPC resolver; the caller supplies only the transport.
pub fn lookup_with<F>(
    keys: &crate::wallet::WalletKeys,
    address: &str,
    resolve: F,
) -> Result<ReverseMatch, String>
where
    F: Fn(&str) -> Result<Candidate, String>,
{
    let held = held_addresses(keys);
    if !held.iter().any(|a| a == address) {
        return Err("That address is not held by this wallet.".into());
    }
    let name = stored_name(keys, address)
        .ok_or("This wallet holds no ENS name for that address.")?;
    let c: Candidate = resolve(&name)?;
    if c.address != address {
        return Err("The stored ENS name no longer resolves to that address.".into());
    }
    Ok(ReverseMatch {
        address: address.to_string(),
        name,
    })
}

/// The wallet's own name records.
pub fn list(keys: &crate::wallet::WalletKeys) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = keys
        .names
        .iter()
        .filter(|(a, l)| ens_resolver::canonical(l).is_some())
        .map(|(a, l)| (a.clone(), l.clone()))
        .collect();
    out.sort();
    out
}

/// Test support: build a wallet whose keys are the given addresses.
///
/// Exposed for the shared-vector test (tests/ens_vectors.rs), which needs
/// a wallet to assert the held-address rule against the SAME fixture the
/// classic wallet uses.
#[doc(hidden)]
pub mod test_support {
    use crate::wallet::{KeyPoolEntry, WalletKey, WalletKeys};

    pub fn keys_with(owned: Vec<String>) -> WalletKeys {
        let keys = owned
            .into_iter()
            .map(|a| WalletKey {
                pubkey: vec![0x02; 33],
                secret: [0u8; 32],
                compressed: true,
                address: a,
                created: None,
            })
            .collect();
        WalletKeys {
            keys,
            default_key: None,
            best_block: None,
            version: None,
            names: vec![],
            scripts: vec![],
            encrypted: false,
            hd_mnemonic: None,
            hd_passphrase: None,
            hd_chain_index: None,
            keypool: vec![],
        }
    }

    /// A wallet whose KEYPOOL holds the given addresses.
    ///
    /// A keypool address has a real key row and has not been handed out,
    /// so it counts as HELD.
    pub fn keys_with_pool(pool: Vec<String>) -> WalletKeys {
        let mut k = keys_with(vec![]);
        k.keypool = pool
            .into_iter()
            .map(|a| KeyPoolEntry {
                index: 0,
                created: 0,
                pubkey: vec![0x02; 33],
                address: a,
            })
            .collect();
        k
    }
}
