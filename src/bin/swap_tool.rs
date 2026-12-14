//! swap_tool — post, list and accept OTC swap offers over secure messaging.
//!
//! This is a thin argv shell: the protocol, signing and book logic live in
//! `tri7_core::swap` where they are tested. Keeping the CLI dumb means the
//! interesting behaviour can be verified without spawning a process.
//!
//! ## What this tool is honest about
//!
//! These are **negotiated OTC offers, not atomic swaps**. Settlement happens
//! out of band on each chain, so a counterparty can default. The signatures
//! give attribution — a public, verifiable record that a specific key committed
//! to specific terms — not escrow. Triangles has no `OP_CHECKLOCKTIMEVERIFY`,
//! which is what an atomic swap would need; that is a consensus change and out
//! of scope here.
//!
//! ## Usage
//!
//! ```text
//! swap_tool create <give_amt> <give_asset> <want_amt> <want_asset> \
//!                  <pay_addr> <ttl_secs> <wallet_key_hex> <book_path>
//! swap_tool list   <book_path>
//! swap_tool show   <book_path> <offer_id>
//! swap_tool cancel <book_path> <offer_id>
//! swap_tool verify <offer_message...> <addr_hash160_hex>
//! ```
//!
//! `create` prints the smsg-ready message on stdout and appends the offer to
//! the book, so the same run both publishes the text and records it locally.
//!
//! Exit codes: 0 ok, 1 refused/failed, 2 usage.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use tri7_core::swap::{hash160, Amount, Offer, OfferBook, MAX_OFFER_TTL_SECS};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = |why: &str| {
        eprintln!("swap_tool: {}", why);
        eprintln!(
            "usage:\n  \
             swap_tool create <give_amt> <give_asset> <want_amt> <want_asset> \
             <pay_addr> <ttl_secs> <wallet_key_hex> <book_path>\n  \
             swap_tool list   <book_path>\n  \
             swap_tool show   <book_path> <offer_id>\n  \
             swap_tool cancel <book_path> <offer_id>\n  \
             swap_tool verify <addr_hash160_hex> <offer_message>"
        );
        ExitCode::from(2)
    };

    let Some(cmd) = args.first() else {
        return usage("no command given");
    };

    match cmd.as_str() {
        "create" => {
            if args.len() != 9 {
                return usage("create takes 8 arguments");
            }
            let give_amt = &args[1];
            let give_asset = &args[2];
            let want_amt = &args[3];
            let want_asset = &args[4];
            let pay_addr = &args[5];
            let ttl: i64 = match args[6].parse() {
                Ok(t) => t,
                Err(_) => return usage("ttl_secs must be an integer"),
            };
            if ttl <= 0 || ttl > MAX_OFFER_TTL_SECS {
                eprintln!(
                    "swap_tool: ttl must be between 1 and {} seconds (30 days)",
                    MAX_OFFER_TTL_SECS
                );
                return ExitCode::from(1);
            }
            let key_hex = &args[7];
            let book_path = PathBuf::from(&args[8]);

            let secret = match parse_key(key_hex) {
                Some(k) => k,
                None => {
                    eprintln!("swap_tool: wallet_key_hex must be 32 bytes of hex");
                    return ExitCode::from(1);
                }
            };
            let pubkey = match pubkey_of(&secret) {
                Some(p) => p,
                None => {
                    eprintln!("swap_tool: that key is not a valid secp256k1 secret");
                    return ExitCode::from(1);
                }
            };
            let addr_hash = hash160(&pubkey);

            let give = match Amount::parse(give_amt, give_asset) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("swap_tool: give: {}", e);
                    return ExitCode::from(1);
                }
            };
            let want = match Amount::parse(want_amt, want_asset) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("swap_tool: want: {}", e);
                    return ExitCode::from(1);
                }
            };

            // Nonce from the clock plus the address hash: unique enough that two
            // identical offers get different ids, and reproducible enough to
            // debug.
            let nonce = format!("{:x}{:02x}", now(), addr_hash[0]);
            let expires = now() + ttl;

            let offer = match Offer::create(
                give,
                want,
                pay_addr,
                expires,
                &nonce,
                &secret,
                pubkey,
                &addr_hash,
            ) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("swap_tool: create failed: {}", e);
                    return ExitCode::from(1);
                }
            };

            // Verify our own work before publishing: an offer that cannot verify
            // is worthless to a counterparty and would be embarrassing sent.
            if let Err(e) = offer.verify(&addr_hash) {
                eprintln!("swap_tool: self-verification failed: {}", e);
                return ExitCode::from(1);
            }

            let mut book = match OfferBook::load(&book_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("swap_tool: could not load book: {}", e);
                    return ExitCode::from(1);
                }
            };
            book.prune(now());
            book.add(offer.clone());
            if let Err(e) = book.save(&book_path) {
                eprintln!("swap_tool: could not save book: {}", e);
                return ExitCode::from(1);
            }

            // The message alone on stdout so it can be piped straight into smsg.
            println!("{}", offer.to_message());
            eprintln!(
                "swap_tool: offer {} expires in {}s, book now has {} offer(s)",
                offer.id,
                ttl,
                book.len()
            );
            ExitCode::SUCCESS
        }

        "list" => {
            if args.len() != 2 {
                return usage("list takes one argument");
            }
            let book = match OfferBook::load(&PathBuf::from(&args[1])) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("swap_tool: {}", e);
                    return ExitCode::from(1);
                }
            };
            let live = book.live(now());
            if live.is_empty() {
                println!("no live offers");
                return ExitCode::SUCCESS;
            }
            println!("{:<18} {:<22} {:<22} {}", "ID", "GIVE", "WANT", "EXPIRES IN");
            for o in live {
                let secs = o.expires - now();
                println!(
                    "{:<18} {:<22} {:<22} {}s",
                    o.id,
                    format!("{} {}", o.give.value, o.give.asset),
                    format!("{} {}", o.want.value, o.want.asset),
                    secs
                );
            }
            ExitCode::SUCCESS
        }

        "show" => {
            if args.len() != 3 {
                return usage("show takes two arguments");
            }
            let book = match OfferBook::load(&PathBuf::from(&args[1])) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("swap_tool: {}", e);
                    return ExitCode::from(1);
                }
            };
            match book.get(&args[2]) {
                Some(o) => {
                    println!("id:       {}", o.id);
                    println!("give:     {} {}", o.give.value, o.give.asset);
                    println!("want:     {} {}", o.want.value, o.want.asset);
                    println!("pay to:   {}", o.pay_addr);
                    println!("expires:  {} ({})", o.expires, if o.is_live(now()) { "live" } else { "EXPIRED" });
                    println!("message:  {}", o.to_message());
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("swap_tool: no offer with id {}", args[2]);
                    ExitCode::from(1)
                }
            }
        }

        "cancel" => {
            if args.len() != 3 {
                return usage("cancel takes two arguments");
            }
            let path = PathBuf::from(&args[1]);
            let mut book = match OfferBook::load(&path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("swap_tool: {}", e);
                    return ExitCode::from(1);
                }
            };
            match book.remove(&args[2]) {
                Some(_) => {
                    if let Err(e) = book.save(&path) {
                        eprintln!("swap_tool: could not save book: {}", e);
                        return ExitCode::from(1);
                    }
                    println!("cancelled {}", args[2]);
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("swap_tool: no offer with id {}", args[2]);
                    ExitCode::from(1)
                }
            }
        }

        "verify" => {
            if args.len() != 3 {
                return usage("verify takes <addr_hash160_hex> <offer_message>");
            }
            let hash = match parse_hex_20(&args[1]) {
                Some(h) => h,
                None => {
                    eprintln!("swap_tool: addr_hash160_hex must be 40 hex characters");
                    return ExitCode::from(1);
                }
            };
            let offer = match Offer::from_message(&args[2]) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("swap_tool: {}", e);
                    return ExitCode::from(1);
                }
            };
            match offer.verify(&hash) {
                Ok(()) => {
                    println!(
                        "valid: {} offers {} {} for {} {}",
                        offer.id, offer.give.value, offer.give.asset, offer.want.value, offer.want.asset
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("swap_tool: INVALID — {}", e);
                    ExitCode::from(1)
                }
            }
        }

        other => usage(&format!("unknown command '{}'", other)),
    }
}

fn parse_key(hex_str: &str) -> Option<[u8; 32]> {
    let b = parse_hex(hex_str)?;
    if b.len() != 32 {
        return None;
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&b);
    Some(k)
}

fn pubkey_of(secret: &[u8; 32]) -> Option<Vec<u8>> {
    use secp256k1::{PublicKey, Secp256k1, SecretKey};
    let sk = SecretKey::from_slice(secret).ok()?;
    Some(
        PublicKey::from_secret_key(&Secp256k1::signing_only(), &sk)
            .serialize()
            .to_vec(),
    )
}

fn parse_hex_20(s: &str) -> Option<[u8; 20]> {
    let b = parse_hex(s)?;
    if b.len() != 20 {
        return None;
    }
    let mut o = [0u8; 20];
    o.copy_from_slice(&b);
    Some(o)
}

fn parse_hex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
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
