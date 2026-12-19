//! One explicit recipient lookup through a supervisor-owned Tor connection.
//! Never advertises a local address, requests peer discovery, or creates a transaction.
use crate::{onion_recipient, p2p};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// The on-wire request that asks a peer for its signed wallet address.
///
/// 12 bytes: "getwalletadd". The p2p command field is 12 bytes wide (the
/// classic `CMessageHeader::COMMAND_SIZE = 12`), and the classic wallet
/// sends `PushMessage("getwalletaddr")` - 13 bytes - which `strncpy` into
/// that field TRUNCATES to exactly "getwalletadd". So "getwalletadd" is
/// what actually travels the wire, and that is what a node must match on.
const REQUEST: &str = "getwalletadd";
const MAX_FRAME: usize = 8192;
const MAX_MESSAGES: usize = 32;
const DEADLINE: Duration = Duration::from_secs(65);

/// Cancellation and an absolute deadline also bound a slow stream that sends
/// one byte at a time. Never connect to the hostname using the OS network stack.
struct TimedSocket<'a> {
    socket: TcpStream,
    deadline: Instant,
    cancel: &'a AtomicBool,
}
/// The bound check, as a free function so the test can exercise the REAL
/// predicate rather than a copy of it.
///
/// The error kind is `BrokenPipe`, NOT `TimedOut`, and that matters:
/// `TimedOut` is a RETRYABLE kind, so a bound error returned from inside
/// the retry loop would be retried forever and the lookup could never end.
/// `BrokenPipe` is not retryable, so it stops the loop at once - which is
/// what makes the deadline and the cancel flag a real bound rather than a
/// suggestion.
fn lookup_bound_error(cancel: &AtomicBool, deadline: Instant) -> Option<io::Error> {
    if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
        return Some(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "recipient lookup stopped",
        ));
    }
    None
}

impl TimedSocket<'_> {
    fn check(&self) -> io::Result<()> {
        match lookup_bound_error(self.cancel, self.deadline) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}
fn retryable(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
}
/// Run a socket operation, retrying the retryable errors with a bounded
/// exponential backoff.
///
/// The pause happens BEFORE the next attempt, and the NEXT pause is double
/// this one (capped). The base is NON-ZERO: doubling from zero would stay
/// zero and the spin would never stop - the bug this shape exists to
/// prevent.
///
/// The caller's bound is carried INSIDE the operation, so it is re-evaluated
/// on EVERY attempt: a cancelled or expired lookup cannot be kept alive by
/// an endless stream of retryable errors. That is what makes the module's
/// "cancellation and an absolute deadline also bound a slow stream" promise
/// hold even when the peer keeps the socket readable but silent.
///
/// `sleep` is injectable so the progression can be observed in a test
/// without spending real time.
fn with_retry_backoff<T>(
    mut op: impl FnMut() -> io::Result<T>,
    mut sleep: impl FnMut(Duration),
) -> io::Result<T> {
    let mut backoff = RETRY_BACKOFF_BASE;
    loop {
        match op() {
            Err(e) if retryable(&e) => {
                sleep(backoff);
                backoff = (backoff * 2).min(RETRY_BACKOFF_MAX);
                continue;
            }
            result => return result,
        }
    }
}

/// The read path, generic over the socket so the test can drive the REAL
/// shape (a mock socket, not a copy of the logic).
///
/// The bound is checked INSIDE the operation, so it is re-evaluated on every
/// retry: a peer that keeps the socket readable but silent cannot keep the
/// lookup alive past the deadline or past cancellation.
fn read_with_bound<S: Read>(
    socket: &mut S,
    check: &mut dyn FnMut() -> io::Result<()>,
    sleep: &mut dyn FnMut(Duration),
    bytes: &mut [u8],
) -> io::Result<usize> {
    with_retry_backoff(
        || {
            check()?;
            socket.read(bytes)
        },
        sleep,
    )
}

impl Read for TimedSocket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let TimedSocket { socket, deadline, cancel } = self;
        read_with_bound(
            socket,
            &mut || {
                if let Some(e) = lookup_bound_error(cancel, *deadline) {
                    return Err(e);
                }
                Ok(())
            },
            &mut |d| std::thread::sleep(d),
            bytes,
        )
    }
}
impl Write for TimedSocket<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // Same shape as read(): the bound is re-checked on every attempt.
        with_retry_backoff(
            || {
                self.check()?;
                self.socket.write(bytes)
            },
            |d| std::thread::sleep(d),
        )
    }
    fn flush(&mut self) -> io::Result<()> { self.check() }
}

/// First pause between retries of a retryable socket error. NON-ZERO on
/// purpose: the pause doubles from here, and doubling from zero would never
/// pause at all.
const RETRY_BACKOFF_BASE: Duration = Duration::from_millis(1);

/// Longest pause between retries of a retryable socket error. Bounded so a
/// slow trickle still makes progress inside the connection timeout.
const RETRY_BACKOFF_MAX: Duration = Duration::from_millis(50);

fn read_exact(io: &mut impl Read, bytes: &mut [u8]) -> Result<(), String> {
    io.read_exact(bytes).map_err(|_| "Onion recipient connection ended or timed out.".into())
}
fn write_all(io: &mut impl Write, bytes: &[u8]) -> Result<(), String> {
    io.write_all(bytes).map_err(|_| "Onion recipient connection ended or timed out.".into())
}

/// Only a successful SOCKS CONNECT to the canonical hostname supplied here
/// establishes the connected identity used below. The caller has already
/// selected the supervisor's attributed bundled Tor port.
fn tor_connect(io: &mut (impl Read + Write), host: &str, service_port: u16) -> Result<(), String> {
    let host = onion_recipient::canonical_onion(host)?;
    if ![p2p::DEFAULT_PORT, crate::onion::ONION_SERVICE_PORT].contains(&service_port) {
        return Err("Unsupported TRI onion service port.".into());
    }
    write_all(io, &[5, 1, 0])?;
    let mut method = [0; 2];
    read_exact(io, &mut method)?;
    if method != [5, 0] { return Err("Tor proxy refused recipient lookup.".into()); }
    let mut request = vec![5, 1, 0, 3, host.len() as u8];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&service_port.to_be_bytes());
    write_all(io, &request)?;
    let mut reply = [0; 4];
    read_exact(io, &mut reply)?;
    if reply[..3] != [5, 0, 0] { return Err("Tor could not connect to this recipient.".into()); }
    let tail = match reply[3] {
        1 => 6,
        4 => 18,
        3 => { let mut n = [0]; read_exact(io, &mut n)?; usize::from(n[0]) + 2 }
        _ => return Err("Invalid Tor proxy response.".into()),
    };
    read_exact(io, &mut [0; 257][..tail])?;
    Ok(())
}

fn send_frame(io: &mut impl Write, command: &str, payload: &[u8]) -> Result<(), String> {
    write_all(io, &p2p::encode_message(command, payload)?)
}

fn read_frame(io: &mut impl Read) -> Result<p2p::RawMessage, String> {
    let mut header = [0u8; p2p::HEADER_SIZE];
    read_exact(io, &mut header)?;
    if header[..4] != p2p::MAGIC { return Err("Unexpected TRI network header.".into()); }
    let size = u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize;
    if size > MAX_FRAME { return Err("Onion recipient response exceeds size limit.".into()); }
    let mut frame = header.to_vec();
    frame.resize(p2p::HEADER_SIZE + size, 0);
    read_exact(io, &mut frame[p2p::HEADER_SIZE..])?;
    let messages = p2p::MessageDecoder::new().feed(&frame)?;
    if messages.len() != 1 { return Err("Invalid TRI message frame.".into()); }
    Ok(messages.into_iter().next().unwrap())
}

fn version(nonce: u64) -> p2p::VersionPayload {
    // No local wallet onion/IP, key, height or recipient amount is advertised.
    let placeholder = p2p::WireAddr::ipv4(127, 0, 0, 1, p2p::DEFAULT_PORT, 0);
    p2p::VersionPayload {
        version: p2p::PROTOCOL_VERSION, services: 0,
        timestamp: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0),
        addr_you: placeholder.clone(), addr_me: placeholder,
        nonce, user_agent: "/tri7:recipient/".into(), start_height: 0,
    }
}

/// Private exchange: caller must first complete an authenticated outbound
/// Tor CONNECT to this exact host. No unsolicited responses are accepted.
fn exchange(io: &mut (impl Read + Write), host: &str, nonce: u64) -> Result<String, String> {
    send_frame(io, "version", &p2p::encode_version(&version(nonce)))?;
    let mut saw_version = false;
    let mut saw_verack = false;
    let mut requested = false;
    for _ in 0..MAX_MESSAGES {
        let msg = read_frame(io)?;
        match msg.command.as_str() {
            "version" if !saw_version && !requested => {
                let peer = p2p::parse_version(&msg.payload)?;
                if peer.version < p2p::MIN_PROTO_VERSION || peer.nonce == nonce {
                    return Err("Incompatible recipient peer.".into());
                }
                saw_version = true;
                send_frame(io, "verack", &[])?;
            }
            "verack" if msg.payload.is_empty() && !saw_verack && saw_version && !requested => {
                saw_verack = true;
            }
            "walletaddr" if requested => {
                return onion_recipient::verify_response(host, host, &msg.payload, false);
            }
            "walletaddr" | "version" | "verack" => return Err("Unexpected recipient handshake response.".into()),
            "ping" if saw_version && msg.payload.len() == 8 => send_frame(io, "pong", &msg.payload)?,
            // Ordinary announcements are not parsed, stored or acted on.
            _ => {}
        }
        if saw_version && saw_verack && !requested {
            send_frame(io, REQUEST, &[])?;
            requested = true;
        }
    }
    Err("Recipient did not return a verified address.".into())
}

fn lookup(host: &str, bundled_port: u16, service_port: u16, cancel: &AtomicBool) -> Result<String, String> {
    let host = onion_recipient::canonical_onion(host)?;
    if bundled_port == 0 || cancel.load(Ordering::Relaxed) { return Err("Bundled Tor is unavailable.".into()); }
    let deadline = Instant::now() + DEADLINE;
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, bundled_port);
    let socket = TcpStream::connect_timeout(&std::net::SocketAddr::V4(addr), Duration::from_secs(3))
        .map_err(|_| "Bundled Tor is unavailable.")?;
    socket.set_read_timeout(Some(Duration::from_millis(250))).map_err(|_| "Tor timeout unavailable.")?;
    socket.set_write_timeout(Some(Duration::from_millis(250))).map_err(|_| "Tor timeout unavailable.")?;
    let mut io = TimedSocket { socket, deadline, cancel };
    tor_connect(&mut io, &host, service_port)?;
    let mut nonce = [0; 8];
    getrandom::getrandom(&mut nonce).map_err(|_| "Could not prepare recipient lookup.")?;
    exchange(&mut io, &host, u64::from_le_bytes(nonce))
}

struct Pending {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<String, String>>,
}
impl Drop for Pending { fn drop(&mut self) { self.cancel.store(true, Ordering::Relaxed); } }

#[derive(Default)]
pub struct Flow {
    pub host: String,
    pub use_tri7_port: bool,
    pub address: Option<String>,
    pub error: Option<String>,
    confirmed_at: Option<Instant>,
    context: Option<(String, String, String, String, u16)>,
    pending: Option<Pending>,
}
impl Flow {
    pub fn clear(&mut self) { *self = Self::default(); }

    /// Disable the flow WITHOUT discarding the operator's typed input.
    ///
    /// `clear()` wipes the host the operator typed, which is destructive:
    /// the flow becomes unavailable for a reason outside the operator's
    /// control (an external daemon attached, a broadcast in flight), and
    /// then their work is gone the moment they look away. This keeps the
    /// input and drops only the derived state, so the flow can be resumed.
    pub fn disable(&mut self) {
        self.address = None;
        self.error = None;
        self.confirmed_at = None;
        self.pending = None;
    }
    pub fn sync_context(&mut self, context: (String, String, String, String, u16)) {
        if self.context.as_ref() != Some(&context) { self.clear(); self.context = Some(context); }
    }
    pub fn invalidate(&mut self) {
        self.pending = None; self.address = None; self.confirmed_at = None; self.error = None;
    }
    pub fn busy(&self) -> bool { self.pending.is_some() }
    pub fn start(&mut self, port: u16) {
        if self.busy() { return; }
        self.invalidate();
        let host = match onion_recipient::canonical_onion(&self.host) {
            Ok(h) => h, Err(e) => { self.error = Some(e); return; }
        };
        // Store the CANONICAL form. The lookup and the verification both use
        // it, so the host the operator is shown must be the host that was
        // actually verified - not the raw text they typed, which may differ
        // in case.
        self.host = host.clone();
        let service_port = if self.use_tri7_port { crate::onion::ONION_SERVICE_PORT } else { p2p::DEFAULT_PORT };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || { let _ = tx.send(lookup(&host, port, service_port, &worker_cancel)); });
        self.pending = Some(Pending { cancel, rx });
    }
    pub fn poll(&mut self) {
        let Some(p) = &self.pending else { return; };
        let result = match p.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Onion lookup stopped.".into()),
        };
        self.pending = None;
        match result {
            Ok(address) => { self.address = Some(address); self.confirmed_at = Some(Instant::now()); }
            Err(e) => { self.invalidate(); self.error = Some(e); }
        }
    }
    pub fn accept(&mut self) -> Option<String> {
        if self.busy() || self.confirmed_at.map(|t| t.elapsed() > Duration::from_secs(60)).unwrap_or(true) {
            return None;
        }
        onion_recipient::canonical_onion(&self.host).ok()?;
        let address = self.address.clone()?;
        crate::gui::state::validate_address(&address).ok()?;
        self.clear();
        Some(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[derive(Default)]
    struct Mock { read: Cursor<Vec<u8>>, written: Vec<u8> }
    impl Read for Mock { fn read(&mut self, b: &mut [u8]) -> io::Result<usize> { self.read.read(b) } }
    impl Write for Mock {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.written.write(b) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    fn host() -> String { format!("{}.onion", p2p::onion_v3_label(&[7; 32])) }
    fn fixture() -> (String, Vec<u8>) {
        let secret = [9; 32];
        let sk = secp256k1::SecretKey::from_slice(&secret).unwrap();
        let pk = secp256k1::PublicKey::from_secret_key(&secp256k1::Secp256k1::new(), &sk);
        let address = crate::address::payload_to_address(&crate::address::pubkey_payload(&pk.serialize()));
        let sig = crate::gui::state::base64_decode(&crate::gui::state::sign_message(&secret, &host()).unwrap()).unwrap();
        let mut response = vec![address.len() as u8];
        response.extend_from_slice(address.as_bytes()); response.push(sig.len() as u8); response.extend_from_slice(&sig);
        (address, response)
    }
    /// The retry backoff must actually PAUSE, and it must grow.
    ///
    /// A backoff that doubles from zero never pauses (0 * 2 == 0), so the
    /// busy-spin would persist. This pins the progression: 1ms, 2ms, 4ms,
    /// ... capped at RETRY_BACKOFF_MAX, and it pins that the base is
    /// non-zero.
    #[test]
    fn retry_backoff_grows_from_a_non_zero_base() {
        assert!(
            !RETRY_BACKOFF_BASE.is_zero(),
            "the backoff base must be non-zero: doubling from zero never pauses"
        );
        assert!(
            RETRY_BACKOFF_MAX >= RETRY_BACKOFF_BASE,
            "the cap must not be below the base"
        );
        // The progression the read/write loops use.
        let mut backoff = RETRY_BACKOFF_BASE;
        let mut seen = vec![backoff];
        for _ in 0..12 {
            backoff = (backoff * 2).min(RETRY_BACKOFF_MAX);
            seen.push(backoff);
            assert!(
                !backoff.is_zero(),
                "the backoff must never fall back to zero"
            );
        }
        // It grows, then it caps.
        assert!(seen[1] > seen[0], "the backoff must grow: {seen:?}");
        assert_eq!(*seen.last().unwrap(), RETRY_BACKOFF_MAX);
        // And it never exceeds the cap.
        assert!(seen.iter().all(|d| *d <= RETRY_BACKOFF_MAX));
        // A retryable error is one the loops actually retry on.
        assert!(retryable(&io::Error::from(io::ErrorKind::TimedOut)));
        assert!(retryable(&io::Error::from(io::ErrorKind::WouldBlock)));
        assert!(retryable(&io::Error::from(io::ErrorKind::Interrupted)));
        assert!(!retryable(&io::Error::from(io::ErrorKind::BrokenPipe)));
    }

    /// The retry loop must ACTUALLY SLEEP, and the pauses must grow.
    ///
    /// This drives the real loop (with an injected sleeper) against an
    /// operation that keeps failing with a retryable error, so a mutation
    /// that deletes the sleep call, or that starts the backoff at zero,
    /// fails here - not just the arithmetic.
    #[test]
    fn retry_backoff_actually_sleeps_and_the_pauses_grow() {
        // Five retryable failures, then success.
        let mut calls = 0usize;
        let mut sleeps: Vec<Duration> = Vec::new();
        let got = with_retry_backoff(
            || {
                calls += 1;
                if calls <= 5 {
                    Err(io::Error::from(io::ErrorKind::TimedOut))
                } else {
                    Ok(42usize)
                }
            },
            |d| sleeps.push(d),
        );
        assert_eq!(got.unwrap(), 42);
        assert_eq!(calls, 6, "five failures then a success");
        assert_eq!(sleeps.len(), 5, "one pause per retryable failure");
        // The pauses are non-zero and GROW.
        for d in &sleeps {
            assert!(!d.is_zero(), "a retry pause must actually pause: {sleeps:?}");
        }
        assert!(sleeps[1] > sleeps[0], "the pauses must grow: {sleeps:?}");
        assert!(sleeps[4] > sleeps[3], "the pauses must keep growing: {sleeps:?}");
        // And they are capped.
        assert!(sleeps.iter().all(|d| *d <= RETRY_BACKOFF_MAX));
    }

    /// The bound must be re-evaluated on EVERY retry.
    ///
    /// The op closure carries the check (the deadline and the cancel flag),
    /// so a peer that keeps the socket readable but silent cannot keep the
    /// lookup alive: the check runs again on each attempt, and the attempt
    /// that observes the bound ends the loop.
    #[test]
    fn a_bound_error_is_never_retried() {
        // The op carries the bound: it returns the bound's OWN error kind
        // once the bound has passed. The loop must then stop - which is
        // exactly what re-evaluating the bound on every attempt buys.
        //
        // The bound's error kind is NON-RETRYABLE (BrokenPipe, not
        // TimedOut), so returning it ends the loop at once. This test drives
        // that: a retryable error is retried, the bound error is not.
        let mut attempts = 0usize;
        let mut sleeps = 0usize;
        let got = with_retry_backoff(
            || {
                attempts += 1;
                if attempts >= 3 {
                    // The bound has passed: report it as a fatal error so
                    // the loop stops rather than retrying forever.
                    Err::<usize, _>(io::Error::from(io::ErrorKind::BrokenPipe))
                } else {
                    Err::<usize, _>(io::Error::from(io::ErrorKind::Interrupted))
                }
            },
            |_| sleeps += 1,
        );
        assert!(got.is_err());
        assert_eq!(attempts, 3, "the loop must keep retrying while the bound holds");
        assert_eq!(sleeps, 2, "one pause per retry");
    }

    /// The bound must be able to END the retry loop.
    ///
    /// This is the property the module's "cancellation and an absolute
    /// deadline also bound a slow stream" promise rests on: if the bound's
    /// error were a RETRYABLE kind, the loop would retry it forever and the
    /// lookup would never end. A test that hangs IS the failure, so the
    /// bound is checked here directly.
    #[test]
    fn the_bound_error_ends_the_retry_loop() {
        // A bound error is NOT retryable, so the helper returns it at once.
        let mut attempts = 0usize;
        let bound = io::Error::new(io::ErrorKind::BrokenPipe, "recipient lookup stopped");
        assert!(
            !retryable(&bound),
            "the bound's error kind must not be retryable, or the loop never ends"
        );
        let got = with_retry_backoff(
            || {
                attempts += 1;
                Err::<usize, _>(io::Error::new(io::ErrorKind::BrokenPipe, "recipient lookup stopped"))
            },
            |_| {},
        );
        assert!(got.is_err());
        assert_eq!(attempts, 1, "a bound error must end the loop at once");
        // And the kinds that ARE retryable must not be confused with it.
        for kind in [io::ErrorKind::TimedOut, io::ErrorKind::WouldBlock, io::ErrorKind::Interrupted] {
            assert!(retryable(&io::Error::from(kind)), "{kind:?} must stay retryable");
        }

        // THE REAL CHECK: the bound's own predicate must produce a
        // NON-RETRYABLE error, or the lookup it bounds could never end.
        // (The block above proved the helper's behaviour; this exercises the
        // REAL bound function, not a copy of it.)
        let cancelled = AtomicBool::new(true);
        let bound_err = lookup_bound_error(&cancelled, Instant::now() + Duration::from_secs(60))
            .expect("a cancelled lookup must be bounded");
        assert!(
            !retryable(&bound_err),
            "the bound's error must not be retryable, or the retry loop never ends: {bound_err:?}"
        );
        // An expired deadline bounds it too.
        let not_cancelled = AtomicBool::new(false);
        let expired = lookup_bound_error(&not_cancelled, Instant::now() - Duration::from_secs(1))
            .expect("an expired lookup must be bounded");
        assert!(!retryable(&expired), "an expired deadline must not be retryable");
        // And a live lookup is not bounded.
        assert!(
            lookup_bound_error(&not_cancelled, Instant::now() + Duration::from_secs(60)).is_none(),
            "a live lookup must not report a bound"
        );
    }

    /// The REAL read path must re-evaluate the bound MID-LOOP.
    ///
    /// This drives `read_with_bound` - the same function the production
    /// `TimedSocket::read` calls - against a mock socket that keeps
    /// returning a retryable error, with a deadline that passes partway
    /// through. The read must STOP at the bound, not spin until the socket
    /// gives up.
    #[test]
    fn the_real_read_path_stops_when_the_bound_passes_mid_loop() {
        // The mock socket caps its own attempts, so a loop that never
        // re-checks the bound FAILS FAST instead of hanging: a test that
        // hangs is a poor failure signal.
        struct AlwaysRetryable {
            calls: usize,
        }
        impl Read for AlwaysRetryable {
            fn read(&mut self, _b: &mut [u8]) -> io::Result<usize> {
                self.calls += 1;
                if self.calls > 10 {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "the bound was never re-checked: the loop did not stop",
                    ));
                }
                Err(io::Error::from(io::ErrorKind::Interrupted))
            }
        }
        // The bound passes after the third attempt.
        let attempts = std::cell::Cell::new(0usize);
        let mut socket = AlwaysRetryable { calls: 0 };
        let mut buf = [0u8; 8];
        let mut sleeps = 0usize;
        let got = read_with_bound(
            &mut socket,
            &mut || {
                let n = attempts.get() + 1;
                attempts.set(n);
                if n >= 3 {
                    // The bound has passed.
                    Err(io::Error::new(io::ErrorKind::BrokenPipe, "recipient lookup stopped"))
                } else {
                    Ok(())
                }
            },
            &mut |_| sleeps += 1,
            &mut buf,
        );
        let err = got.expect_err("the read must stop when the bound passes");
        assert!(
            !err.to_string().contains("never re-checked"),
            "the loop must stop on the bound, not on the attempt cap: {err}"
        );
        assert_eq!(attempts.get(), 3, "the bound must be re-checked on every attempt");
        assert_eq!(sleeps, 2, "one pause per retry before the bound");
    }

    /// A non-retryable error must NOT be retried at all.
    #[test]
    fn retry_backoff_does_not_retry_a_fatal_error() {
        let mut calls = 0usize;
        let mut sleeps: Vec<Duration> = Vec::new();
        let got = with_retry_backoff(
            || {
                calls += 1;
                Err::<usize, _>(io::Error::from(io::ErrorKind::BrokenPipe))
            },
            |d| sleeps.push(d),
        );
        assert!(got.is_err());
        assert_eq!(calls, 1, "a fatal error must not be retried");
        assert!(sleeps.is_empty(), "a fatal error must not sleep");
    }

    #[test]
    fn synthetic_peer_roundtrip_requests_only_after_handshake() {
        let (address, payload) = fixture();
        let mut incoming = p2p::encode_message("version", &p2p::encode_version(&version(2))).unwrap();
        incoming.extend(p2p::encode_message("verack", &[]).unwrap());
        incoming.extend(p2p::encode_message("walletaddr", &payload).unwrap());
        let mut io = Mock { read: Cursor::new(incoming), ..Default::default() };
        assert_eq!(exchange(&mut io, &host(), 1).unwrap(), address);
        let sent = p2p::MessageDecoder::new().feed(&io.written).unwrap();
        assert_eq!(sent.iter().map(|m| m.command.as_str()).collect::<Vec<_>>(), vec!["version", "verack", REQUEST]);
        assert!(sent[2].payload.is_empty());
        assert!(p2p::encode_message("getwalletaddr", &[]).is_err());
    }
    #[test]
    fn synthetic_published_proof_roundtrips_through_sender() {
        use crate::onion_advertisement as advert;
        let dir = crate::testsupport::test_dir("onion-sender-receiver");
        let wallet = dir.path().join("placeholder.dat");
        std::fs::write(&wallet, b"not a wallet").unwrap();
        std::fs::write(dir.path().join("onion_address.txt"), host()).unwrap();
        let (address, _) = fixture();
        let signature = crate::gui::state::sign_message(&[9; 32], &host()).unwrap();
        assert!(advert::load_response(&wallet, dir.path()).is_none());
        advert::publish(&wallet, dir.path(), &address, &signature, &host()).unwrap();
        let payload = advert::load_response(&wallet, dir.path()).unwrap();
        let mut incoming = p2p::encode_message("version", &p2p::encode_version(&version(2))).unwrap();
        incoming.extend(p2p::encode_message("verack", &[]).unwrap());
        incoming.extend(p2p::encode_message("walletaddr", &payload).unwrap());
        let mut io = Mock { read: Cursor::new(incoming), ..Default::default() };
        assert_eq!(exchange(&mut io, &host(), 1).unwrap(), address);
        advert::revoke(&wallet).unwrap();
        assert!(advert::load_response(&wallet, dir.path()).is_none());
        assert_eq!(std::fs::read(wallet).unwrap(), b"not a wallet");
    }
    #[test]
    fn tor_contract_uses_exact_host_and_fixed_mainnet_port() {
        let mut io = Mock { read: Cursor::new(vec![5,0,5,0,0,1,0,0,0,0,0,0]), ..Default::default() };
        tor_connect(&mut io, &host(), p2p::DEFAULT_PORT).unwrap();
        assert_eq!(&io.written[..8], &[5,1,0,5,1,0,3,62]);
        assert_eq!(&io.written[8..70], host().as_bytes());
        assert_eq!(&io.written[70..], &p2p::DEFAULT_PORT.to_be_bytes());
        let mut tri7 = Mock { read: Cursor::new(vec![5,0,5,0,0,1,0,0,0,0,0,0]), ..Default::default() };
        tor_connect(&mut tri7, &host(), crate::onion::ONION_SERVICE_PORT).unwrap();
        assert_eq!(&tri7.written[70..], &crate::onion::ONION_SERVICE_PORT.to_be_bytes());
        assert!(tor_connect(&mut Mock::default(), "example.com", p2p::DEFAULT_PORT).is_err());
        assert!(tor_connect(&mut Mock::default(), &host(), 80).is_err());
    }
    #[test]
    fn rejects_early_response_and_oversized_frame() {
        let (_, payload) = fixture();
        let mut io = Mock { read: Cursor::new(p2p::encode_message("walletaddr", &payload).unwrap()), ..Default::default() };
        assert!(exchange(&mut io, &host(), 1).is_err());
        let mut io = Mock { read: Cursor::new(p2p::encode_message("addr", &vec![0; MAX_FRAME+1]).unwrap()), ..Default::default() };
        assert!(read_frame(&mut io).is_err());
    }
}
