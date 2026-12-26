//! Read-only local market snapshot preview. The source is an untrusted
//! operator-supplied JSON document; no claims of settlement are verified here.
//! No network I/O, wallet keys, orders or funds are used.

use serde::Deserialize;

pub const MAX_SNAPSHOT_BYTES: usize = 4096;
pub const MAX_AGE_SECS: i64 = 3600;
pub const MAX_FUTURE_SECS: i64 = 60;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    Mainnet,
    Testnet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Source {
    #[serde(rename = "reference")]
    Reference,
    #[serde(rename = "reported-settlement")]
    ReportedSettlement,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Reference => "reference (unverified)",
            Self::ReportedSettlement => "reported settlement (unverified)",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    price: String,
    source: Source,
    #[serde(rename = "tradeCount")]
    trade_count: u64,
}

impl Quote {
    pub fn price(&self) -> &str {
        &self.price
    }

    pub fn source(&self) -> Source {
        self.source
    }

    pub fn trade_count(&self) -> u64 {
        self.trade_count
    }

    fn valid(&self) -> bool {
        valid_price(&self.price)
            && match self.source {
                Source::Reference => self.trade_count == 0,
                Source::ReportedSettlement => (1..=1_000_000).contains(&self.trade_count),
            }
    }
}

fn deserialize_quote<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Quote>, D::Error> {
    Quote::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Quotes {
    #[serde(rename = "BTC", default, deserialize_with = "deserialize_quote")]
    btc: Option<Quote>,
    #[serde(rename = "ETH", default, deserialize_with = "deserialize_quote")]
    eth: Option<Quote>,
    #[serde(rename = "USDT", default, deserialize_with = "deserialize_quote")]
    usdt: Option<Quote>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    version: String,
    network: Network,
    #[serde(rename = "asOf")]
    as_of: i64,
    quotes: Quotes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Current,
    Stale,
    InvalidClock,
}

/// Decimal text remains exact, without converting to a floating point price.
/// Bound the integer width and use up to 18 fractional digits.
fn valid_price(price: &str) -> bool {
    let (whole, fraction) = price.split_once('.').map_or((price, None), |(a, b)| (a, Some(b)));
    if whole.is_empty() || whole.len() > 18 || !whole.bytes().all(|b| b.is_ascii_digit())
        || (whole.len() > 1 && whole.starts_with('0'))
    {
        return false;
    }
    if let Some(f) = fraction {
        if f.is_empty() || f.len() > 18 || !f.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    price.bytes().any(|b| (b'1'..=b'9').contains(&b))
}

impl Snapshot {
    pub fn parse_at(text: &str, expected: Network, now: i64) -> Result<Self, &'static str> {
        if text.len() > MAX_SNAPSHOT_BYTES {
            return Err("Snapshot exceeds 4096 bytes.");
        }
        let snapshot: Self = serde_json::from_str(text).map_err(|_| "Invalid snapshot JSON or fields.")?;
        if snapshot.version != "TRI-MARKET/1" {
            return Err("Unsupported market snapshot version.");
        }
        if snapshot.network != expected {
            return Err("Snapshot belongs to a different network.");
        }
        if snapshot.freshness_at(now) == Freshness::InvalidClock {
            return Err("Invalid local clock or future-dated snapshot.");
        }
        for pair in ["BTC", "ETH", "USDT"] {
            if let Some(quote) = snapshot.quote(pair) {
                if !quote.valid() {
                    return Err("Invalid price or inconsistent reported trade count.");
                }
            }
        }
        Ok(snapshot)
    }

    pub fn as_of(&self) -> i64 {
        self.as_of
    }

    pub fn freshness_at(&self, now: i64) -> Freshness {
        if now <= 0 || now > MAX_SAFE_INTEGER || self.as_of <= 0 || self.as_of > MAX_SAFE_INTEGER
            || self.as_of > now.saturating_add(MAX_FUTURE_SECS) {
            Freshness::InvalidClock
        } else if now.saturating_sub(self.as_of) > MAX_AGE_SECS {
            Freshness::Stale
        } else {
            Freshness::Current
        }
    }

    pub fn quote(&self, asset: &str) -> Option<&Quote> {
        match asset {
            "BTC" => self.quotes.btc.as_ref(),
            "ETH" => self.quotes.eth.as_ref(),
            "USDT" => self.quotes.usdt.as_ref(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 1_800_000_000;
    const EXAMPLE: &str = r#"{"version":"TRI-MARKET/1","network":"mainnet","asOf":1800000000,"quotes":{"BTC":{"price":"0.00000001","source":"reference","tradeCount":0},"ETH":{"price":"0.000035710000000001","source":"reported-settlement","tradeCount":2}}}"#;

    #[test]
    fn preserves_decimal_strings_and_marks_missing_pair() {
        let s = Snapshot::parse_at(EXAMPLE, Network::Mainnet, NOW).unwrap();
        assert_eq!(s.quote("BTC").unwrap().price(), "0.00000001");
        assert_eq!(s.quote("ETH").unwrap().price(), "0.000035710000000001");
        assert_eq!(s.quote("ETH").unwrap().trade_count(), 2);
        assert_eq!(s.quote("ETH").unwrap().source().label(), "reported settlement (unverified)");
        assert!(s.quote("USDT").is_none());
    }

    #[test]
    fn rejects_bad_decimals_and_count() {
        for invalid in ["0", "0.00", "01", "-1", "+1", "1e-9", ".1", "1.", "1.1234567890123456789", "1234567890123456789"] {
            assert!(!valid_price(invalid), "{invalid}");
        }
        for valid in ["1", "1.0", "0.000000000000000001", "123456789012345678"] {
            assert!(valid_price(valid), "{valid}");
        }
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"0.00000001\"", "0.00000001"), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"tradeCount\":0", "\"tradeCount\":1"), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"tradeCount\":2", "\"tradeCount\":0"), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"tradeCount\":2", "\"tradeCount\":1000001"), Network::Mainnet, NOW).is_err());
    }

    #[test]
    fn rejects_wrong_network_invalid_clock_future_and_schema() {
        assert!(Snapshot::parse_at(EXAMPLE, Network::Testnet, NOW).is_err());
        assert!(Snapshot::parse_at(EXAMPLE, Network::Mainnet, NOW - 61).is_err());
        assert!(Snapshot::parse_at(EXAMPLE, Network::Mainnet, 0).is_err());
        assert!(Snapshot::parse_at(EXAMPLE, Network::Mainnet, MAX_SAFE_INTEGER + 1).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("1800000000", "9007199254740992"), Network::Mainnet, MAX_SAFE_INTEGER).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"version\"", "\"extra\":true,\"version\""), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"price\"", "\"extra\":true,\"price\""), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("TRI-MARKET/1", "TRI-MARKET/2"), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"quotes\":{", "\"quotes\":{\"BTC\":null,"), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&EXAMPLE.replace("\"BTC\"", "\"UNKNOWN\""), Network::Mainnet, NOW).is_err());
        assert!(Snapshot::parse_at(&" ".repeat(MAX_SNAPSHOT_BYTES + 1), Network::Mainnet, NOW).is_err());
    }

    #[test]
    fn freshness_rechecked_at_display_time() {
        let s = Snapshot::parse_at(EXAMPLE, Network::Mainnet, NOW).unwrap();
        assert_eq!(s.freshness_at(NOW + 3600), Freshness::Current);
        assert_eq!(s.freshness_at(NOW + 3601), Freshness::Stale);
        assert_eq!(s.freshness_at(NOW - 61), Freshness::InvalidClock);
        assert_eq!(s.freshness_at(NOW - 60), Freshness::Current);
    }
}
