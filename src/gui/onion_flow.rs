//! One explicit recipient lookup through a supervisor-owned Tor connection.
//! Never advertises a local address, requests peer discovery, or creates a transaction.
use crate::{onion_recipient, p2p};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const REQUEST: &str = "getwalletadd"; // 12-byte on-wire legacy request.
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
impl TimedSocket<'_> {
    fn check(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "recipient lookup stopped"));
        }
        Ok(())
    }
}
fn retryable(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
}
impl Read for TimedSocket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            self.check()?;
            match self.socket.read(bytes) { Err(e) if retryable(&e) => continue, result => return result }
        }
    }
}
impl Write for TimedSocket<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            self.check()?;
            match self.socket.write(bytes) { Err(e) if retryable(&e) => continue, result => return result }
        }
    }
    fn flush(&mut self) -> io::Result<()> { self.check() }
}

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
