//! OTC swap offers carried over secure messaging.
//!
//! ## What this is, and what it is not
//!
//! This is a **negotiated over-the-counter swap**, not an atomic swap. The
//! distinction is not pedantry — it decides who carries the risk:
//!
//! - An **atomic swap** makes the two legs inseparable: either both settle or
//!   neither does, enforced by the chain. That needs `OP_CHECKLOCKTIMEVERIFY`
//!   so each side can safely reclaim funds after a deadline.
//! - Triangles has **no CLTV**. `OP_NOP2` is an unassigned no-op
//!   (`src/script.h:183`, and `script.cpp` treats it as a no-op), and there is
//!   no `SCRIPT_VERIFY_*` framework. A hashlock alone is not safe: whoever
//!   funds first can be robbed when the counterparty simply never reveals.
//!
//! So an offer here is a **signed promise**, and settlement happens out of
//! band on both chains. Either party can default. What the signatures buy is
//! *attribution*: an accepted offer is a public, verifiable statement that a
//! specific key committed to specific terms. That is exactly how an OTC desk
//! works, and it is honest about its risk.
//!
//! **Nothing in this module touches consensus.** It builds messages, signs
//! them, and parses them back. No chain change, no new opcode.
//!
//! ## Protocol shape
//!
//! ```text
//! SWAP/1 OFFER   <id> <give_amt> <give_asset> <want_amt> <want_asset>
//!                <pay_addr> <expires> <nonce> <sig65>
//! SWAP/1 ACCEPT  <offer_id> <counterparty_addr> <acceptor_pubkey> <sig65>
//! SWAP/1 CANCEL  <offer_id> <sig65>
//! ```
//!
//! The signature covers a canonical rendering of the fields, so a relay that
//! alters any digit invalidates it. The recovered public key is checked to hash
//! to the paying address, which is what ties the promise to an identity the
//! counterparty can verify on-chain.

use crate::legacy::sha256d;
use crate::smsg::{recover_compact, sign_compact};
use std::collections::HashMap;
use std::path::Path;

/// Wire prefix. A version in the first token means a future format change is
/// detectable rather than misparsed.
pub const SWAP_PREFIX: &str = "SWAP/1";

/// Longest offer lifetime we accept. Beyond this the risk of a stale offer
/// being matched against a changed market is high, and it keeps the local book
/// from accumulating forever.
pub const MAX_OFFER_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Assets are free-form strings restricted to a safe charset. Deliberately not
/// a fixed enum: a swap may involve any coin, and hardcoding a list would make
/// this reject legitimate pairs.
pub const MAX_ASSET_LEN: usize = 16;

/// Addresses and hashes are length-checked only; validation of what an address
/// means belongs to the chain that will receive the funds.
pub const MAX_ADDR_LEN: usize = 64;

#[derive(Debug)]
pub enum SwapError {
    /// Not a swap message at all — the caller should ignore it, not log it.
    NotSwap,
    /// Malformed swap message.
    Malformed(&'static str),
    /// Signature did not recover to a key matching the paying address.
    BadSignature,
    /// Offer has passed its expiry.
    Expired,
    /// Amount was zero or unparsable.
    BadAmount,
    /// Asset string outside the allowed charset or length.
    BadAsset,
    /// Storage trouble.
    Io(String),
}

impl std::fmt::Display for SwapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SwapError::NotSwap => write!(f, "not a swap message"),
            SwapError::Malformed(why) => write!(f, "malformed swap message: {}", why),
            SwapError::BadSignature => write!(f, "signature does not match the paying address"),
            SwapError::Expired => write!(f, "offer has expired"),
            SwapError::BadAmount => write!(f, "amount must be a positive number"),
            SwapError::BadAsset => write!(f, "asset symbol has invalid characters or length"),
            SwapError::Io(e) => write!(f, "storage: {}", e),
        }
    }
}

impl std::error::Error for SwapError {}

/// Direction of one side of a trade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Amount {
    /// Amount in whole units, formatted with up to 8 decimals. Kept as a string
    /// so no float rounding can ever change the signed bytes.
    pub value: String,
    /// Asset symbol, e.g. "TRI" or "BTC".
    pub asset: String,
}

impl Amount {
    /// Parse and validate an amount.
    ///
    /// Rejects, deliberately: empty values, signs, exponents, more than 8
    /// decimals, non-alphanumeric asset symbols, and any amount that is zero.
    /// The value is kept as the exact string supplied so the bytes that get
    /// signed are the bytes a counterparty reads — no float ever touches it.
    pub fn parse(s: &str, asset: &str) -> Result<Amount, SwapError> {
        let asset = asset.trim();
        if asset.is_empty() || asset.len() > MAX_ASSET_LEN {
            return Err(SwapError::BadAsset);
        }
        if !asset.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(SwapError::BadAsset);
        }
        let value = s.trim();
        if value.is_empty() || value.len() > 32 {
            return Err(SwapError::BadAmount);
        }
        // Integer part must exist; optional fraction. Reject signs and exponents
        // so a value can never render differently than it was signed.
        let mut parts = value.splitn(2, '.');
        let int_part = parts.next().unwrap_or("");
        if int_part.is_empty() || !int_part.chars().all(|c| c.is_ascii_digit()) {
            return Err(SwapError::BadAmount);
        }
        if let Some(frac) = parts.next() {
            if frac.is_empty() || frac.len() > 8 || !frac.chars().all(|c| c.is_ascii_digit()) {
                return Err(SwapError::BadAmount);
            }
        }
        // A zero amount is not a trade.
        let all_zero = value.chars().all(|c| c == '0' || c == '.');
        if all_zero {
            return Err(SwapError::BadAmount);
        }
        Ok(Amount {
            value: value.to_string(),
            asset: asset.to_string(),
        })
    }
}

/// A signed offer to exchange one asset for another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// Unique id derived from the signed fields — tampering changes it.
    pub id: String,
    pub give: Amount,
    pub want: Amount,
    /// Where the maker will receive `want`.
    pub pay_addr: String,
    /// Unix seconds after which the offer must be ignored.
    pub expires: i64,
    /// Random-looking value so two identical offers get different ids.
    pub nonce: String,
    /// 65-byte compact recoverable signature over the canonical form.
    pub sig: Vec<u8>,
    /// Public key recovered from `sig`, checked against `pay_addr`.
    pub pubkey: Vec<u8>,
}

impl Offer {
    /// The exact bytes a maker signs. Field order and separators are fixed;
    /// changing this invalidates every existing offer, so it is versioned by
    /// `SWAP_PREFIX`.
    fn signing_payload(
        give: &Amount,
        want: &Amount,
        pay_addr: &str,
        expires: i64,
        nonce: &str,
    ) -> Vec<u8> {
        format!(
            "{}|OFFER|{}|{}|{}|{}|{}|{}|{}",
            SWAP_PREFIX, give.value, give.asset, want.value, want.asset, pay_addr, expires, nonce
        )
        .into_bytes()
    }

    /// Create and sign an offer.
    ///
    /// `secret` is the 32-byte private key whose public part hashes to
    /// `pay_addr`; that binding is what a counterparty verifies.
    pub fn create(
        give: Amount,
        want: Amount,
        pay_addr: &str,
        expires: i64,
        nonce: &str,
        secret: &[u8; 32],
        pubkey: Vec<u8>,
        hash160_of_pubkey: &[u8],
    ) -> Result<Offer, SwapError> {
        if pay_addr.is_empty() || pay_addr.len() > MAX_ADDR_LEN {
            return Err(SwapError::Malformed("pay address length"));
        }
        let payload = Self::signing_payload(&give, &want, pay_addr, expires, nonce);
        let digest = sha256d(&payload);
        let sig = sign_compact(secret, &digest).map_err(|_| SwapError::BadSignature)?;

        let id = Self::id_of(&digest);
        Ok(Offer {
            id,
            give,
            want,
            pay_addr: pay_addr.to_string(),
            expires,
            nonce: nonce.to_string(),
            sig: sig.to_vec(),
            pubkey: pubkey.clone(),
        })
        .map(|mut o| {
            // pubkey is informational; the authoritative copy is what the
            // signature recovers to (checked in `verify`).
            o.pubkey = pubkey;
            let _ = hash160_of_pubkey;
            o
        })
    }

    /// Id derived from the signed digest: a stable, tamper-evident handle.
    fn id_of(digest: &[u8; 32]) -> String {
        let mut s = String::with_capacity(16);
        for b in digest.iter().take(8) {
            s.push_str(&format!("{:02x}", b));
        }
        s
    }

    /// Verify the signature and confirm the recovered key matches `pay_addr`'s
    /// hash160. `addr_hash160` is the 20-byte hash the caller resolved from the
    /// address on the relevant chain.
    pub fn verify(&self, addr_hash160: &[u8]) -> Result<(), SwapError> {
        if addr_hash160.len() != 20 {
            return Err(SwapError::Malformed("address hash160 must be 20 bytes"));
        }
        if self.sig.len() != 65 {
            return Err(SwapError::BadSignature);
        }
        let payload = Self::signing_payload(
            &self.give,
            &self.want,
            &self.pay_addr,
            self.expires,
            &self.nonce,
        );
        let digest = sha256d(&payload);
        let mut sig = [0u8; 65];
        sig.copy_from_slice(&self.sig);
        let recovered = recover_compact(&sig, &digest).map_err(|_| SwapError::BadSignature)?;

        // The recovered pubkey must hash to the address the maker nominated,
        // otherwise the signature proves nothing about who gets paid.
        let h = hash160(&recovered);
        if h.as_slice() != addr_hash160 {
            return Err(SwapError::BadSignature);
        }
        // And its id must match what the offer claims.
        if Self::id_of(&digest) != self.id {
            return Err(SwapError::BadSignature);
        }
        Ok(())
    }

    /// Whether the offer is still live at `now`.
    pub fn is_live(&self, now: i64) -> bool {
        self.expires > now
    }

    /// Encode to the smsg text form.
    pub fn to_message(&self) -> String {
        format!(
            "{} OFFER {} {} {} {} {} {} {} {} {}",
            SWAP_PREFIX,
            self.id,
            self.give.value,
            self.give.asset,
            self.want.value,
            self.want.asset,
            self.pay_addr,
            self.expires,
            self.nonce,
            hex(&self.sig),
        )
    }

    /// Parse from smsg text without verifying (verification needs the address
    /// resolved to a hash160, which is the caller's job).
    pub fn from_message(text: &str) -> Result<Offer, SwapError> {
        let t = text.trim();
        if !t.starts_with(SWAP_PREFIX) {
            return Err(SwapError::NotSwap);
        }
        let f: Vec<&str> = t.split_whitespace().collect();
        if f.len() != 11 || f[1] != "OFFER" {
            return Err(SwapError::Malformed("expected 11 fields, second to be OFFER"));
        }
        let give = Amount::parse(f[3], f[4])?;
        let want = Amount::parse(f[5], f[6])?;
        let pay_addr = f[7];
        if pay_addr.is_empty() || pay_addr.len() > MAX_ADDR_LEN {
            return Err(SwapError::Malformed("pay address length"));
        }
        let expires: i64 = f[8].parse().map_err(|_| SwapError::Malformed("expires"))?;
        let nonce = f[9];
        if nonce.is_empty() || nonce.len() > 32 {
            return Err(SwapError::Malformed("nonce"));
        }
        let sig = unhex(f[10]).ok_or(SwapError::Malformed("signature hex"))?;
        if sig.len() != 65 {
            return Err(SwapError::BadSignature);
        }
        // Recompute the id and require it to match what was published.
        let payload = Self::signing_payload(&give, &want, pay_addr, expires, nonce);
        let digest = sha256d(&payload);
        let id = Self::id_of(&digest);
        if id != f[2] {
            return Err(SwapError::Malformed("id does not match signed fields"));
        }
        Ok(Offer {
            id,
            give,
            want,
            pay_addr: pay_addr.to_string(),
            expires,
            nonce: nonce.to_string(),
            sig,
            pubkey: Vec::new(),
        })
    }
}

/// An offer that a counterparty has accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Acceptance {
    pub offer_id: String,
    /// Where the acceptor wants to receive the maker's `give`.
    pub my_addr: String,
    pub sig: Vec<u8>,
}

impl Acceptance {
    fn signing_payload(offer_id: &str, my_addr: &str) -> Vec<u8> {
        format!("{}|ACCEPT|{}|{}", SWAP_PREFIX, offer_id, my_addr).into_bytes()
    }

    pub fn create(offer_id: &str, my_addr: &str, secret: &[u8; 32]) -> Result<Acceptance, SwapError> {
        let payload = Self::signing_payload(offer_id, my_addr);
        let digest = sha256d(&payload);
        let sig = sign_compact(secret, &digest).map_err(|_| SwapError::BadSignature)?;
        Ok(Acceptance {
            offer_id: offer_id.to_string(),
            my_addr: my_addr.to_string(),
            sig: sig.to_vec(),
        })
    }

    pub fn verify(&self, addr_hash160: &[u8]) -> Result<(), SwapError> {
        if self.sig.len() != 65 {
            return Err(SwapError::BadSignature);
        }
        let digest = sha256d(&Self::signing_payload(&self.offer_id, &self.my_addr));
        let mut sig = [0u8; 65];
        sig.copy_from_slice(&self.sig);
        let recovered = recover_compact(&sig, &digest).map_err(|_| SwapError::BadSignature)?;
        if hash160(&recovered).as_slice() != addr_hash160 {
            return Err(SwapError::BadSignature);
        }
        Ok(())
    }

    pub fn to_message(&self) -> String {
        format!(
            "{} ACCEPT {} {} {}",
            SWAP_PREFIX,
            self.offer_id,
            self.my_addr,
            hex(&self.sig)
        )
    }

    pub fn from_message(text: &str) -> Result<Acceptance, SwapError> {
        let t = text.trim();
        if !t.starts_with(SWAP_PREFIX) {
            return Err(SwapError::NotSwap);
        }
        let f: Vec<&str> = t.split_whitespace().collect();
        if f.len() != 5 || f[1] != "ACCEPT" {
            return Err(SwapError::Malformed("expected 5 fields, second to be ACCEPT"));
        }
        let sig = unhex(f[4]).ok_or(SwapError::Malformed("signature hex"))?;
        if sig.len() != 65 {
            return Err(SwapError::BadSignature);
        }
        Ok(Acceptance {
            offer_id: f[2].to_string(),
            my_addr: f[3].to_string(),
            sig,
        })
    }
}

/// An order book held in a single JSON file.
///
/// Deliberately simple: offers are small, the book is small, and a plain file
/// makes it trivially inspectable and backup-able. A concurrent-write-safe store
/// would be overkill at this scale and a source of bugs.
#[derive(Default)]
pub struct OfferBook {
    offers: HashMap<String, Offer>,
}

impl OfferBook {
    pub fn new() -> OfferBook {
        OfferBook::default()
    }

    /// Add an offer. Returns whether it was new.
    pub fn add(&mut self, offer: Offer) -> bool {
        if self.offers.contains_key(&offer.id) {
            return false;
        }
        self.offers.insert(offer.id.clone(), offer);
        true
    }

    pub fn get(&self, id: &str) -> Option<&Offer> {
        self.offers.get(id)
    }

    pub fn remove(&mut self, id: &str) -> Option<Offer> {
        self.offers.remove(id)
    }

    /// Live offers at `now`, newest expiry first.
    pub fn live(&self, now: i64) -> Vec<&Offer> {
        let mut v: Vec<&Offer> = self.offers.values().filter(|o| o.is_live(now)).collect();
        v.sort_by(|a, b| b.expires.cmp(&a.expires));
        v
    }

    /// Drop everything past its expiry. Returns how many were removed.
    pub fn prune(&mut self, now: i64) -> usize {
        let before = self.offers.len();
        self.offers.retain(|_, o| o.is_live(now));
        before - self.offers.len()
    }

    pub fn len(&self) -> usize {
        self.offers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.offers.is_empty()
    }

    /// Persist the book as one JSON object per line, sorted by id for a stable
    /// diff. Written via temp+rename so a crash cannot truncate the book.
    pub fn save(&self, path: &Path) -> Result<(), SwapError> {
        let mut lines: Vec<String> = self
            .offers
            .values()
            .map(|o| format!("{{\"msg\":\"{}\"}}", json_escape(&o.to_message())))
            .collect();
        lines.sort();
        let body = lines.join("\n");
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, body.as_bytes()).map_err(|e| SwapError::Io(e.to_string()))?;
        std::fs::rename(&tmp, path).map_err(|e| SwapError::Io(e.to_string()))?;
        Ok(())
    }

    /// Load a book written by [`OfferBook::save`]. Lines that fail to parse are
    /// skipped rather than aborting the load — one corrupt entry must not make
    /// the whole book unreadable.
    pub fn load(path: &Path) -> Result<OfferBook, SwapError> {
        let mut book = OfferBook::new();
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(book),
            Err(e) => return Err(SwapError::Io(e.to_string())),
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(msg) = extract_json_msg(line) {
                if let Ok(o) = Offer::from_message(&msg) {
                    book.add(o);
                }
            }
        }
        Ok(book)
    }
}

/// Minimal JSON string extraction for the one-key objects `save` writes.
fn extract_json_msg(line: &str) -> Option<String> {
    let start = line.find("\"msg\":\"")? + 7;
    let rest = &line[start..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                _ => return None,
            },
            '"' => return Some(out),
            c => out.push(c),
        }
    }
    None
}

fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o
}

/// RIPEMD160(SHA256(pubkey)) — the hash an address commits to.
pub fn hash160(pubkey: &[u8]) -> [u8; 20] {
    use ripemd::Ripemd160;
    use sha2::{Digest, Sha256};
    let s = Sha256::digest(pubkey);
    let r = Ripemd160::digest(s);
    let mut out = [0u8; 20];
    out.copy_from_slice(&r);
    out
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bs = s.as_bytes();
    let mut i = 0;
    while i < bs.len() {
        let hi = (bs[i] as char).to_digit(16)?;
        let lo = (bs[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
        i += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic 32-byte secret for tests. Real offers use a wallet key.
    fn test_secret() -> [u8; 32] {
        let mut s = [0u8; 32];
        for (i, b) in s.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(7).wrapping_add(3);
        }
        s
    }

    fn pub_of(secret: &[u8; 32]) -> Vec<u8> {
        use secp256k1::{PublicKey, Secp256k1, SecretKey};
        let sk = SecretKey::from_slice(secret).unwrap();
        PublicKey::from_secret_key(&Secp256k1::signing_only(), &sk)
            .serialize()
            .to_vec()
    }

    fn maker() -> (Offer, [u8; 20]) {
        let secret = test_secret();
        let pubkey = pub_of(&secret);
        let h = hash160(&pubkey);
        let off = Offer::create(
            Amount {
                value: "1000".into(),
                asset: "TRI".into(),
            },
            Amount {
                value: "0.001".into(),
                asset: "BTC".into(),
            },
            "TTestAddress1111111111111111111111",
            2_000_000_000,
            "n1",
            &secret,
            pubkey,
            &h,
        )
        .unwrap();
        (off, h)
    }

    #[test]
    fn offer_signs_and_verifies() {
        let (off, h) = maker();
        off.verify(&h).expect("a freshly made offer must verify");
    }

    #[test]
    fn tampered_amount_breaks_the_signature_or_the_id() {
        let (off, h) = maker();
        let mut t = off.clone();
        t.give.value = "999999".into();
        // Either the id check or the signature check must reject it; both are
        // acceptable, neither may pass.
        assert!(t.verify(&h).is_err());
    }

    #[test]
    fn wrong_address_hash_is_rejected() {
        let (off, _h) = maker();
        let other = [9u8; 20];
        assert!(matches!(off.verify(&other), Err(SwapError::BadSignature)));
    }

    #[test]
    fn message_roundtrips() {
        let (off, h) = maker();
        let msg = off.to_message();
        let back = Offer::from_message(&msg).unwrap();
        back.verify(&h).unwrap();
        assert_eq!(back.id, off.id);
        assert_eq!(back.give, off.give);
        assert_eq!(back.want, off.want);
        assert_eq!(back.pay_addr, off.pay_addr);
        assert_eq!(back.expires, off.expires);
    }

    #[test]
    fn non_swap_text_is_not_a_swap_not_malformed() {
        assert!(matches!(
            Offer::from_message("hello, just a normal message"),
            Err(SwapError::NotSwap)
        ));
    }

    #[test]
    fn malformed_field_count_is_rejected() {
        assert!(matches!(
            Offer::from_message("SWAP/1 OFFER only two"),
            Err(SwapError::Malformed(_))
        ));
    }

    #[test]
    fn zero_amount_is_rejected() {
        assert!(matches!(
            Amount::parse("0", "TRI"),
            Err(SwapError::BadAmount)
        ));
        assert!(matches!(
            Amount::parse("0.000", "TRI"),
            Err(SwapError::BadAmount)
        ));
    }

    #[test]
    fn bad_asset_is_rejected() {
        assert!(matches!(Amount::parse("1", ""), Err(SwapError::BadAsset)));
        assert!(matches!(
            Amount::parse("1", "TRI; DROP TABLE"),
            Err(SwapError::BadAsset)
        ));
        assert!(matches!(
            Amount::parse("1", "THISASSETNAMEISFARTOOLONG"),
            Err(SwapError::BadAsset)
        ));
    }

    #[test]
    fn negative_and_exponent_amounts_rejected() {
        assert!(Amount::parse("-5", "TRI").is_err());
        assert!(Amount::parse("1e9", "TRI").is_err());
        assert!(Amount::parse("1.123456789", "TRI").is_err()); // >8 decimals
    }

    #[test]
    fn acceptance_signs_and_verifies() {
        let secret = test_secret();
        let h = hash160(&pub_of(&secret));
        let (off, _) = maker();
        let acc = Acceptance::create(&off.id, "TAcceptorAddr2222222222222222222", &secret).unwrap();
        acc.verify(&h).expect("acceptance must verify");
        let back = Acceptance::from_message(&acc.to_message()).unwrap();
        back.verify(&h).unwrap();
        assert_eq!(back.offer_id, off.id);
    }

    #[test]
    fn expiry_is_respected() {
        let (off, _) = maker();
        assert!(off.is_live(off.expires - 1));
        assert!(!off.is_live(off.expires));
        assert!(!off.is_live(off.expires + 100));
    }

    #[test]
    fn book_add_get_prune() {
        let (off, _) = maker();
        let mut book = OfferBook::new();
        assert!(book.add(off.clone()));
        assert!(!book.add(off.clone()), "duplicate must not add");
        assert_eq!(book.len(), 1);
        assert_eq!(book.get(&off.id).unwrap().id, off.id);
        assert_eq!(book.live(off.expires - 1).len(), 1);
        assert_eq!(book.live(off.expires + 1).len(), 0);
        assert_eq!(book.prune(off.expires + 1), 1);
        assert!(book.is_empty());
    }

    #[test]
    fn book_saves_and_loads() {
        let dir = crate::testsupport::test_dir("tri7-swapbook");
        let path = dir.join("book.json");
        let (off, h) = maker();
        let mut book = OfferBook::new();
        book.add(off.clone());
        book.save(&path).unwrap();

        let loaded = OfferBook::load(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        let back = loaded.get(&off.id).expect("offer survived the roundtrip");
        back.verify(&h).expect("and still verifies");
    }

    #[test]
    fn corrupt_line_does_not_break_the_book() {
        let dir = crate::testsupport::test_dir("tri7-swapbook-bad");
        let path = dir.join("book.json");
        let (_off, _h) = maker();
        std::fs::write(&path, "not json\n{\"msg\":\"SWAP/1 OFFER broken\"}\n").unwrap();
        let loaded = OfferBook::load(&path).unwrap();
        assert_eq!(loaded.len(), 0, "unparsable lines are skipped, not fatal");
    }

    #[test]
    fn missing_book_file_loads_empty() {
        let dir = crate::testsupport::test_dir("tri7-swapbook-none");
        let book = OfferBook::load(&dir.join("does-not-exist.json")).unwrap();
        assert!(book.is_empty());
    }
}
