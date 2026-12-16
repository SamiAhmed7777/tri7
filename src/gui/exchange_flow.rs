//! Read-only SWAP/1 message inspector for the desktop wallet.
//!
//! Both signers must use mainnet TRI P2PKH identities in this preview.
//! An acceptance signs a short offer ID, not the full offer. Neither
//! signature establishes funds, identity, safe settlement or a valid
//! payment destination on another chain. No messaging or payment actions.

use crate::gui::state::{parse_tri, validate_address};
use crate::swap::{Acceptance, Amount, Offer, MAX_OFFER_TTL_SECS};

pub const MAX_MESSAGE_BYTES: usize = 512;

#[derive(Debug, PartialEq, Eq)]
pub struct VerifiedTerms {
    pub id: String,
    pub give: Amount,
    pub want: Amount,
    pub maker: String,
    pub responder: Option<String>,
    pub expires: i64,
}

fn canonical_message(text: &str) -> Result<&str, String> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err("Message is too long.".into());
    }
    let text = text.trim();
    if !text.bytes().all(|b| (32..=126).contains(&b) && b != b'|')
        || text.contains("  ")
    {
        return Err("Expected a single-line canonical SWAP/1 message.".into());
    }
    Ok(text)
}

fn check_amount(amount: &Amount) -> Result<(), String> {
    if !amount.asset.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
        return Err("Expected uppercase asset symbols.".into());
    }
    if amount.asset == "TRI" && parse_tri(&amount.value)? <= 0 {
        return Err("TRI amount must be positive.".into());
    }
    Ok(())
}

fn signer_payload(address: &str, signature: &[u8]) -> Result<[u8; 21], String> {
    if !matches!(signature.first().copied(), Some(31..=34)) {
        return Err("Expected a compressed compact signature.".into());
    }
    validate_address(address)
}

pub fn inspect_at(offer_text: &str, reply_text: &str, now: i64) -> Result<VerifiedTerms, String> {
    if now < 0 {
        return Err("A valid local clock is required.".into());
    }
    let text = canonical_message(offer_text)?;
    let offer = Offer::from_message(text).map_err(|e| e.to_string())?;
    if offer.to_message() != text {
        return Err("Offer is not in canonical SWAP/1 form.".into());
    }
    check_amount(&offer.give)?;
    check_amount(&offer.want)?;
    if (offer.give.asset == "TRI") == (offer.want.asset == "TRI") {
        return Err("Expected exactly one TRI side.".into());
    }
    if offer.expires <= now || offer.expires.saturating_sub(now) > MAX_OFFER_TTL_SECS {
        return Err("Offer expired or expires more than 30 days from now.".into());
    }
    let payload = signer_payload(&offer.pay_addr, &offer.sig)?;
    offer.verify(&payload[1..]).map_err(|e| e.to_string())?;

    let reply = canonical_message(reply_text)?;
    let responder = if reply.is_empty() {
        None
    } else {
        let acceptance = Acceptance::from_message(reply).map_err(|e| e.to_string())?;
        if acceptance.to_message() != reply || acceptance.offer_id != offer.id {
            return Err("Reply does not match this canonical offer ID.".into());
        }
        if acceptance.my_addr == offer.pay_addr {
            return Err("Expected a different TRI signing address for the reply.".into());
        }
        let payload = signer_payload(&acceptance.my_addr, &acceptance.sig)?;
        acceptance.verify(&payload[1..]).map_err(|e| e.to_string())?;
        Some(acceptance.my_addr)
    };

    Ok(VerifiedTerms {
        id: offer.id,
        give: offer.give,
        want: offer.want,
        maker: offer.pay_addr,
        responder,
        expires: offer.expires,
    })
}

#[derive(Default)]
pub struct Inspector {
    pub offer_text: String,
    pub reply_text: String,
    checked: Option<Checked>,
}

struct Checked {
    offer: String,
    reply: String,
    at: i64,
    result: Result<VerifiedTerms, String>,
}

impl Inspector {
    pub fn invalidate(&mut self) {
        self.checked = None;
    }

    pub fn check_at(&mut self, now: i64) {
        // Bound stored snapshots as well as parser input.
        if self.offer_text.len() > MAX_MESSAGE_BYTES || self.reply_text.len() > MAX_MESSAGE_BYTES {
            self.invalidate();
            return;
        }
        self.checked = Some(Checked {
            offer: self.offer_text.clone(),
            reply: self.reply_text.clone(),
            at: now,
            result: inspect_at(&self.offer_text, &self.reply_text, now),
        });
    }

    pub fn result_at(&self, now: i64) -> Option<Result<&VerifiedTerms, &str>> {
        let checked = self.checked.as_ref()?;
        if checked.offer != self.offer_text || checked.reply != self.reply_text {
            return None;
        }
        match &checked.result {
            Ok(terms) if now < checked.at || now >= terms.expires => {
                Some(Err("Offer expired or the local clock changed. Check again."))
            }
            Ok(terms) => Some(Ok(terms)),
            Err(error) => Some(Err(error.as_str())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::hash160;
    use secp256k1::{PublicKey, Secp256k1, SecretKey};

    const NOW: i64 = 1_800_000_000;
    const MAKER: [u8; 32] = [1; 32]; // public synthetic test key, never fund
    const TAKER: [u8; 32] = [2; 32];

    fn public(key: &[u8; 32]) -> Vec<u8> {
        PublicKey::from_secret_key(&Secp256k1::signing_only(), &SecretKey::from_slice(key).unwrap())
            .serialize()
            .to_vec()
    }

    fn address(key: &[u8; 32]) -> String {
        crate::wallet::pubkey_to_address(&public(key))
    }

    fn offer(value: &str, want_asset: &str, expires: i64, nonce: &str) -> Offer {
        let pk = public(&MAKER);
        let h = hash160(&pk);
        Offer::create(
            Amount::parse(value, "TRI").unwrap(),
            Amount::parse("0.00000001", want_asset).unwrap(),
            &address(&MAKER), expires, nonce, &MAKER, pk, &h,
        ).unwrap()
    }

    fn reply(id: &str, address: &str, secret: &[u8; 32]) -> String {
        Acceptance::create(id, address, secret).unwrap().to_message()
    }

    #[test]
    fn verifies_both_signers_and_preserves_decimal_terms() {
        let o = offer("1.2300", "BTC", NOW + 60, "fixture");
        let message = o.to_message();
        let maker = inspect_at(&message, "", NOW).unwrap();
        assert_eq!(maker.give.value, "1.2300");
        assert!(maker.responder.is_none());
        let accepted = reply(&o.id, &address(&TAKER), &TAKER);
        let verified = inspect_at(&message, &accepted, NOW).unwrap();
        assert_eq!(verified.maker, address(&MAKER));
        assert_eq!(verified.responder, Some(address(&TAKER)));
        assert_eq!(verified.want.value, "0.00000001");
    }

    #[test]
    fn refuses_mutated_oversized_ambiguous_and_expired_offers() {
        let o = offer("1.2300", "BTC", NOW + 60, "fixture");
        let message = o.to_message();
        for bad in [
            message.replace("1.2300", "1.23"),
            message.replace("SWAP/1", "SWAP/10"),
            message.replace(" OFFER ", "  OFFER "),
            message.replace("fixture", "fix|ture"),
            message.replace(address(&MAKER).as_str(), address(&TAKER).as_str()),
            "x".repeat(MAX_MESSAGE_BYTES + 1),
            offer("0.0000001", "BTC", NOW + 60, "fixture").to_message(),
            offer("2222223", "BTC", NOW + 60, "fixture").to_message(),
            offer("1", "TRI", NOW + 60, "fixture").to_message(),
            offer("1", "btc", NOW + 60, "fixture").to_message(),
            offer("1", "BTC", NOW, "fixture").to_message(),
            offer("1", "BTC", NOW + MAX_OFFER_TTL_SECS + 1, "fixture").to_message(),
        ] {
            assert!(inspect_at(&bad, "", NOW).is_err());
        }
        let mut signed_by_wrong_key = o.clone();
        signed_by_wrong_key.sig = offer("2", "BTC", NOW + 60, "fixture").sig;
        assert!(inspect_at(&signed_by_wrong_key.to_message(), "", NOW).is_err());
    }

    #[test]
    fn refuses_unrelated_and_wrong_key_replies_and_stale_view() {
        let o = offer("1", "BTC", NOW + 60, "fixture");
        let message = o.to_message();
        for bad in [
            reply("aaaaaaaaaaaaaaaa", &address(&TAKER), &TAKER),
            reply(&o.id, &address(&MAKER), &MAKER),
            reply(&o.id, &address(&TAKER), &MAKER),
            "SWAP/1 ACCEPT missing".into(),
        ] {
            assert!(inspect_at(&message, &bad, NOW).is_err());
        }
        let mut inspector = Inspector::default();
        inspector.offer_text = message;
        inspector.reply_text = reply(&o.id, &address(&TAKER), &TAKER);
        inspector.check_at(NOW);
        assert!(inspector.result_at(NOW).unwrap().is_ok());
        assert!(inspector.result_at(NOW + 60).unwrap().is_err());
        assert!(inspector.result_at(NOW - 1).unwrap().is_err());
        inspector.reply_text.clear();
        assert!(inspector.result_at(NOW).is_none());
    }
}
