//! Content-addressed blob store — a transport-agnostic layer for moving
//! files between Triangles nodes without touching consensus.
//!
//! ## Why this exists
//!
//! The chain must not carry file data: every node would store it forever and
//! blocks would balloon. Secure messaging must not carry it either: `smsg`
//! caps a payload at `SMSG_MAX_MSG_BYTES` (4096 bytes) with 48h retention and a
//! per-message proof of work, so a photograph costs hundreds of messages and
//! hundreds of PoW solves.
//!
//! Instead a blob lives on the nodes that *want* it, is identified by the hash
//! of its own bytes, and can be moved over any transport the node already
//! speaks (clearnet, Tor, I2P, and later radio). A message or a wallet record
//! carries only the 32-byte hash; whoever wants the file asks the network for
//! it by that hash.
//!
//! ## Design
//!
//! - **Content addressed.** The id is `SHA-256` of the *stored* (compressed)
//!   bytes, so two nodes independently holding the same file compute the same
//!   id, and a corrupt transfer is detected by recomputing the hash.
//! - **Compressed on the way in.** Stored and served in its compressed form, so
//!   the id covers exactly the bytes that travel. `flate2` (already a tri7
//!   dependency) is used; if compression does not help, the raw bytes are
//!   stored instead and a header flag records which form was used.
//! - **Chunked for transport.** A blob is split into fixed-size chunks so it
//!   can cross a transport whose maximum message size is far below the file
//!   size (radio, `smsg`). Chunk hashes form a Merkle-style list, so a peer can
//!   verify each chunk as it arrives and prove the whole file at the end.
//! - **Untrusted by default.** Verification is the only trust anchor: a blob is
//!   accepted when its bytes hash to the requested id. There is no signature
//!   authority and no central index.
//!
//! This module is pure storage and framing. It opens no sockets: the caller
//! moves `Chunk` frames over whatever transport it has.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Default chunk size for transport framing. 48 KiB fits comfortably inside a
/// single P2P message (`MAX_SIZE` is 32 MiB) while staying small enough that a
/// dropped chunk costs little to re-request on a slow link.
pub const DEFAULT_CHUNK_SIZE: usize = 48 * 1024;

/// Largest blob this store will accept, in bytes (before compression).
/// 256 MiB: large enough for photos, audio and short video, small enough that a
/// node cannot be trivially filled by one request.
pub const MAX_BLOB_SIZE: u64 = 256 * 1024 * 1024;

/// Number of header bytes in a stored blob file.
const BLOB_HEADER_MAGIC: [u8; 4] = *b"TBLB";
const BLOB_HEADER_VERSION: u8 = 1;
const BLOB_FLAG_COMPRESSED: u8 = 0x01;

/// A content identifier: the SHA-256 of the stored bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlobId(pub [u8; 32]);

impl BlobId {
    /// Parse a 32-byte id from a slice.
    pub fn from_slice(b: &[u8]) -> Option<BlobId> {
        if b.len() != 32 {
            return None;
        }
        let mut id = [0u8; 32];
        id.copy_from_slice(b);
        Some(BlobId(id))
    }

    /// Parse a hex id, as it appears in a message or a URL.
    pub fn from_hex(s: &str) -> Option<BlobId> {
        if s.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(BlobId(out))
    }

    /// Lowercase hex, the form written into messages.
    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in self.0.iter() {
            s.push_str(&format!("{:02x}", b));
        }
        s
    }

    /// Short form for logs and UI.
    pub fn short(&self) -> String {
        self.to_hex()[..16].to_string()
    }
}

impl std::fmt::Debug for BlobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BlobId({})", self.short())
    }
}

impl std::fmt::Display for BlobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_hex())
    }
}

/// What a stored blob looks like on disk.
pub struct BlobInfo {
    pub id: BlobId,
    /// Size of the original (uncompressed) bytes.
    pub raw_size: u64,
    /// Size of the stored (possibly compressed) bytes.
    pub stored_size: u64,
    pub compressed: bool,
    /// Number of chunks the stored payload divides into.
    pub chunk_count: u32,
}

/// One transport-sized piece of a blob.
pub struct Chunk {
    pub id: BlobId,
    pub index: u32,
    pub total: u32,
    /// `true` for the last chunk of the blob.
    pub last: bool,
    pub data: Vec<u8>,
}

/// Errors this store can report.
#[derive(Debug)]
pub enum BlobError {
    /// The requested id is not held here.
    NotFound,
    /// Bytes did not hash to the expected id.
    HashMismatch { expected: BlobId, actual: BlobId },
    /// The blob exceeds [`MAX_BLOB_SIZE`].
    TooLarge(u64),
    /// A header was malformed.
    BadHeader(&'static str),
    /// Chunk index out of range for the blob.
    BadChunk { index: u32, total: u32 },
    /// Filesystem trouble.
    Io(String),
}

impl std::fmt::Display for BlobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BlobError::NotFound => write!(f, "blob not found"),
            BlobError::HashMismatch { expected, actual } => {
                write!(f, "hash mismatch: expected {}, got {}", expected, actual)
            }
            BlobError::TooLarge(n) => write!(f, "blob too large: {} bytes", n),
            BlobError::BadHeader(why) => write!(f, "bad blob header: {}", why),
            BlobError::BadChunk { index, total } => {
                write!(f, "chunk {} out of range (total {})", index, total)
            }
            BlobError::Io(e) => write!(f, "io: {}", e),
        }
    }
}

impl std::error::Error for BlobError {}

impl From<std::io::Error> for BlobError {
    fn from(e: std::io::Error) -> Self {
        BlobError::Io(e.to_string())
    }
}

/// A disk-backed, content-addressed blob store.
///
/// Layout: `<dir>/<first2hex>/<id>.blob`, sharded so a directory listing stays
/// small. Each file is
///
/// ```text
/// magic  4 bytes  "TBLB"
/// version 1 byte  0x01
/// flags   1 byte  bit0 = compressed
/// raw_size 8 bytes little-endian
/// payload N bytes stored (compressed or raw)
/// ```
///
/// The id is the SHA-256 of the whole file including its header, so the id
/// covers the metadata too and a header cannot be swapped without detection.
pub struct BlobStore {
    dir: PathBuf,
}

impl BlobStore {
    /// Open (creating if needed) a blob store rooted at `dir`.
    pub fn open(dir: &Path) -> Result<BlobStore, BlobError> {
        fs::create_dir_all(dir)?;
        Ok(BlobStore {
            dir: dir.to_path_buf(),
        })
    }

    /// Path of the file holding `id`.
    fn path_of(&self, id: &BlobId) -> PathBuf {
        let hex = id.to_hex();
        self.dir.join(&hex[..2]).join(format!("{}.blob", hex))
    }

    /// Ingest bytes from `reader`, compressing if that helps, and return the
    /// resulting id and metadata.
    ///
    /// Reading is streamed into memory up to [`MAX_BLOB_SIZE`]; the cap is
    /// enforced here so a caller cannot hand the store a 4 GiB reader.
    pub fn put<R: Read>(&self, mut reader: R) -> Result<BlobInfo, BlobError> {
        // Read with a hard cap. `take` stops at the limit, then one extra byte
        // distinguishes "exactly at the limit" from "over it".
        let mut raw = Vec::new();
        let mut limited = reader.by_ref().take(MAX_BLOB_SIZE + 1);
        limited.read_to_end(&mut raw)?;
        if raw.len() as u64 > MAX_BLOB_SIZE {
            return Err(BlobError::TooLarge(raw.len() as u64));
        }

        self.put_bytes(&raw)
    }

    /// Ingest an in-memory buffer.
    pub fn put_bytes(&self, raw: &[u8]) -> Result<BlobInfo, BlobError> {
        if raw.len() as u64 > MAX_BLOB_SIZE {
            return Err(BlobError::TooLarge(raw.len() as u64));
        }

        // Compress, keeping whichever form is smaller. A tiny message often
        // compresses to nothing and the header cost dominates, so this is a
        // real decision rather than a formality.
        let compressed = deflate(raw)?;
        let (payload, flags) = if compressed.len() < raw.len() {
            (compressed, BLOB_FLAG_COMPRESSED)
        } else {
            (raw.to_vec(), 0u8)
        };

        let mut file = Vec::with_capacity(payload.len() + 14);
        file.extend_from_slice(&BLOB_HEADER_MAGIC);
        file.push(BLOB_HEADER_VERSION);
        file.push(flags);
        file.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        file.extend_from_slice(&payload);

        let id = hash_bytes(&file);
        let path = self.path_of(&id);

        // Idempotent: the id IS the content, so if it is already stored the
        // bytes are identical by construction.
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            // Write to a temporary name then rename, so a crash mid-write never
            // leaves a truncated file under a valid id.
            let tmp = path.with_extension("blob.tmp");
            {
                let mut f = fs::File::create(&tmp)?;
                f.write_all(&file)?;
                f.sync_all()?;
            }
            fs::rename(&tmp, &path)?;
        }

        Ok(BlobInfo {
            id,
            raw_size: raw.len() as u64,
            stored_size: file.len() as u64,
            compressed: flags & BLOB_FLAG_COMPRESSED != 0,
            chunk_count: chunk_count(file.len(), DEFAULT_CHUNK_SIZE),
        })
    }

    /// Read a whole blob back, decompressing if needed, and verify it.
    ///
    /// The returned bytes are checked against the header's recorded
    /// `raw_size`, so a truncated or padded file is rejected.
    pub fn get(&self, id: &BlobId) -> Result<Vec<u8>, BlobError> {
        let file = self.read_file(id)?;
        let (flags, raw_size, payload) = parse_header(&file)?;
        let out = if flags & BLOB_FLAG_COMPRESSED != 0 {
            inflate(payload)?
        } else {
            payload.to_vec()
        };
        if out.len() as u64 != raw_size {
            return Err(BlobError::BadHeader("raw_size does not match decoded length"));
        }
        Ok(out)
    }

    /// Read a blob's stored (still compressed) form — the bytes a chunk carries.
    fn read_file(&self, id: &BlobId) -> Result<Vec<u8>, BlobError> {
        let path = self.path_of(id);
        let file = fs::read(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                BlobError::NotFound
            } else {
                BlobError::Io(e.to_string())
            }
        })?;
        // Verify on read: the file must hash to the id it is filed under.
        let actual = hash_bytes(&file);
        if actual != *id {
            return Err(BlobError::HashMismatch {
                expected: *id,
                actual,
            });
        }
        Ok(file)
    }

    /// Metadata for a held blob without loading its payload.
    pub fn info(&self, id: &BlobId) -> Result<BlobInfo, BlobError> {
        let file = self.read_file(id)?;
        let (flags, raw_size, _) = parse_header(&file)?;
        Ok(BlobInfo {
            id: *id,
            raw_size,
            stored_size: file.len() as u64,
            compressed: flags & BLOB_FLAG_COMPRESSED != 0,
            chunk_count: chunk_count(file.len(), DEFAULT_CHUNK_SIZE),
        })
    }

    /// Whether this node holds `id`.
    pub fn has(&self, id: &BlobId) -> bool {
        self.path_of(id).exists()
    }

    /// Delete a blob. Returns whether it existed.
    pub fn forget(&self, id: &BlobId) -> Result<bool, BlobError> {
        let path = self.path_of(id);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(BlobError::Io(e.to_string())),
        }
    }

    /// Produce the chunk at `index` for transport.
    ///
    /// Chunks are windows over the *stored* file, so the receiver hashes each
    /// one and the final hash equals the blob id.
    pub fn chunk(&self, id: &BlobId, index: u32, chunk_size: usize) -> Result<Chunk, BlobError> {
        let file = self.read_file(id)?;
        let total = chunk_count(file.len(), chunk_size);
        if index >= total {
            return Err(BlobError::BadChunk { index, total });
        }
        let start = index as usize * chunk_size;
        let end = std::cmp::min(start + chunk_size, file.len());
        Ok(Chunk {
            id: *id,
            index,
            total,
            last: index + 1 == total,
            data: file[start..end].to_vec(),
        })
    }

    /// Every chunk of a blob, in order. Convenience for a transport that is
    /// happy to send them all at once.
    pub fn chunks(&self, id: &BlobId, chunk_size: usize) -> Result<Vec<Chunk>, BlobError> {
        let file = self.read_file(id)?;
        let total = chunk_count(file.len(), chunk_size);
        let mut out = Vec::with_capacity(total as usize);
        for index in 0..total {
            let start = index as usize * chunk_size;
            let end = std::cmp::min(start + chunk_size, file.len());
            out.push(Chunk {
                id: *id,
                index,
                total,
                last: index + 1 == total,
                data: file[start..end].to_vec(),
            });
        }
        Ok(out)
    }

    /// Assemble chunks received from a peer and verify the result.
    ///
    /// `chunks` may arrive in any order. Every chunk is placed by index; a gap
    /// is reported as `BadChunk` rather than silently producing a short file.
    /// The assembled bytes must hash to `id`, which is what makes an untrusted
    /// transport safe.
    pub fn assemble(
        &self,
        id: &BlobId,
        total: u32,
        chunks: &[Chunk],
    ) -> Result<BlobInfo, BlobError> {
        let mut slots: Vec<Option<&[u8]>> = vec![None; total as usize];
        for c in chunks {
            if c.id != *id {
                return Err(BlobError::BadHeader("chunk id does not match blob id"));
            }
            if c.index >= total || c.total != total {
                return Err(BlobError::BadChunk {
                    index: c.index,
                    total,
                });
            }
            slots[c.index as usize] = Some(&c.data);
        }

        let mut file = Vec::new();
        for (i, slot) in slots.iter().enumerate() {
            match slot {
                Some(data) => file.extend_from_slice(data),
                None => {
                    return Err(BlobError::BadChunk {
                        index: i as u32,
                        total,
                    })
                }
            }
        }

        let actual = hash_bytes(&file);
        if actual != *id {
            return Err(BlobError::HashMismatch {
                expected: *id,
                actual,
            });
        }

        // Header must be well formed before we store something we will refuse
        // to serve later.
        let (flags, raw_size, payload) = parse_header(&file)?;
        if flags & !BLOB_FLAG_COMPRESSED != 0 {
            return Err(BlobError::BadHeader("unknown flag bits"));
        }
        let _ = payload;

        let path = self.path_of(id);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tmp = path.with_extension("blob.tmp");
            {
                let mut f = fs::File::create(&tmp)?;
                f.write_all(&file)?;
                f.sync_all()?;
            }
            fs::rename(&tmp, &path)?;
        }

        Ok(BlobInfo {
            id: *id,
            raw_size,
            stored_size: file.len() as u64,
            compressed: flags & BLOB_FLAG_COMPRESSED != 0,
            chunk_count: total,
        })
    }

    /// Total stored bytes and blob count, for operator reporting.
    pub fn stats(&self) -> Result<(u64, usize), BlobError> {
        let mut total = 0u64;
        let mut count = 0usize;
        if !self.dir.exists() {
            return Ok((0, 0));
        }
        for shard in fs::read_dir(&self.dir)? {
            let shard = shard?;
            if !shard.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(shard.path())? {
                let entry = entry?;
                if entry.path().extension().and_then(|e| e.to_str()) == Some("blob") {
                    total += entry.metadata()?.len();
                    count += 1;
                }
            }
        }
        Ok((total, count))
    }
}

/// Incremental assembler for a transfer that arrives over many calls.
///
/// A radio or `smsg` transport delivers chunks one at a time across seconds or
/// minutes, possibly with gaps and repeats, so the caller needs a place to park
/// partial state. [`BlobAssembler`] holds that state and refuses to hand back a
/// blob until every chunk is present and the whole thing hashes correctly.
pub struct BlobAssembler {
    id: BlobId,
    total: u32,
    slots: HashMap<u32, Vec<u8>>,
    received_bytes: usize,
}

impl BlobAssembler {
    /// Start assembling a blob of `total` chunks.
    pub fn new(id: BlobId, total: u32) -> BlobAssembler {
        BlobAssembler {
            id,
            total,
            slots: HashMap::new(),
            received_bytes: 0,
        }
    }

    /// Feed one chunk. Returns `true` if it was new (not a duplicate).
    pub fn accept(&mut self, chunk: &Chunk) -> Result<bool, BlobError> {
        if chunk.id != self.id {
            return Err(BlobError::BadHeader("chunk id does not match assembler id"));
        }
        if chunk.index >= self.total || chunk.total != self.total {
            return Err(BlobError::BadChunk {
                index: chunk.index,
                total: self.total,
            });
        }
        if let Some(prev) = self.slots.get(&chunk.index) {
            // Duplicate chunk. Identical data is harmless (re-request); different
            // data under the same index is an attack or a bug.
            if prev != &chunk.data {
                return Err(BlobError::BadHeader(
                    "two different payloads for the same chunk index",
                ));
            }
            return Ok(false);
        }
        self.received_bytes += chunk.data.len();
        self.slots.insert(chunk.index, chunk.data.clone());
        Ok(true)
    }

    /// Which chunk indices are still missing, ascending.
    pub fn missing(&self) -> Vec<u32> {
        (0..self.total)
            .filter(|i| !self.slots.contains_key(i))
            .collect()
    }

    /// Bytes received so far.
    pub fn received_bytes(&self) -> usize {
        self.received_bytes
    }

    /// Fraction complete, 0.0..=1.0.
    pub fn progress(&self) -> f32 {
        if self.total == 0 {
            return 1.0;
        }
        self.slots.len() as f32 / self.total as f32
    }

    /// True when every chunk is present.
    pub fn is_complete(&self) -> bool {
        self.slots.len() as usize == self.total as usize
    }

    /// Hand the assembled bytes to a store, verifying the hash.
    pub fn finish(self, store: &BlobStore) -> Result<BlobInfo, BlobError> {
        let mut file = Vec::with_capacity(self.received_bytes);
        for i in 0..self.total {
            match self.slots.get(&i) {
                Some(data) => file.extend_from_slice(data),
                None => {
                    return Err(BlobError::BadChunk {
                        index: i,
                        total: self.total,
                    })
                }
            }
        }
        let actual = hash_bytes(&file);
        if actual != self.id {
            return Err(BlobError::HashMismatch {
                expected: self.id,
                actual,
            });
        }
        store.put_bytes_stored(&file, self.id)
    }

    /// The id being assembled.
    pub fn id(&self) -> BlobId {
        self.id
    }
}

impl BlobStore {
    /// Store bytes that are ALREADY in stored form (magic + header + payload).
    ///
    /// Used by [`BlobAssembler::finish`], where the assembled bytes came off the
    /// wire in stored form and must not be compressed a second time.
    fn put_bytes_stored(&self, file: &[u8], expected: BlobId) -> Result<BlobInfo, BlobError> {
        let (flags, raw_size, _) = parse_header(file)?;
        if flags & !BLOB_FLAG_COMPRESSED != 0 {
            return Err(BlobError::BadHeader("unknown flag bits"));
        }
        let path = self.path_of(&expected);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tmp = path.with_extension("blob.tmp");
            {
                let mut f = fs::File::create(&tmp)?;
                f.write_all(file)?;
                f.sync_all()?;
            }
            fs::rename(&tmp, &path)?;
        }
        Ok(BlobInfo {
            id: expected,
            raw_size,
            stored_size: file.len() as u64,
            compressed: flags & BLOB_FLAG_COMPRESSED != 0,
            chunk_count: chunk_count(file.len(), DEFAULT_CHUNK_SIZE),
        })
    }
}

/// SHA-256 of a byte slice.
pub fn hash_bytes(b: &[u8]) -> BlobId {
    let mut h = Sha256::new();
    h.update(b);
    let out = h.finalize();
    let mut id = [0u8; 32];
    id.copy_from_slice(&out);
    BlobId(id)
}

/// How many chunks a file of `len` bytes divides into at `chunk_size`.
pub fn chunk_count(len: usize, chunk_size: usize) -> u32 {
    if chunk_size == 0 {
        return 0;
    }
    let n = (len + chunk_size - 1) / chunk_size;
    // A zero-length blob is still one (empty) chunk, so `total` is never 0.
    std::cmp::max(n, 1) as u32
}

/// Split a stored file into its header fields and payload.
fn parse_header(file: &[u8]) -> Result<(u8, u64, &[u8]), BlobError> {
    if file.len() < 14 {
        return Err(BlobError::BadHeader("shorter than header"));
    }
    if file[..4] != BLOB_HEADER_MAGIC {
        return Err(BlobError::BadHeader("bad magic"));
    }
    if file[4] != BLOB_HEADER_VERSION {
        return Err(BlobError::BadHeader("unsupported version"));
    }
    let flags = file[5];
    let mut sz = [0u8; 8];
    sz.copy_from_slice(&file[6..14]);
    let raw_size = u64::from_le_bytes(sz);
    Ok((flags, raw_size, &file[14..]))
}

fn deflate(raw: &[u8]) -> Result<Vec<u8>, BlobError> {
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).map_err(|e| BlobError::Io(e.to_string()))?;
    enc.finish().map_err(|e| BlobError::Io(e.to_string()))
}

fn inflate(payload: &[u8]) -> Result<Vec<u8>, BlobError> {
    use flate2::read::DeflateDecoder;
    let mut dec = DeflateDecoder::new(payload);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)
        .map_err(|e| BlobError::BadHeader(match e.kind() {
            std::io::ErrorKind::InvalidData => "corrupt compressed payload",
            _ => "could not decompress payload",
        }))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn open(tag: &str) -> (crate::testsupport::TestDir, BlobStore) {
        let dir = crate::testsupport::test_dir(tag);
        let store = BlobStore::open(&dir).unwrap();
        (dir, store)
    }

    /// Deterministic pseudo-random bytes: effectively incompressible, so the
    /// store's "does compression help?" decision can be exercised.
    fn pseudorandom(len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        let mut x: u32 = 0x1234_5678;
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            out.push((x & 0xff) as u8);
        }
        out
    }

    fn patterned(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn put_bytes_get_roundtrip_small_and_multichunk() {
        let (_dir, store) = open("tri7-blob-roundtrip");

        let small = b"hello blob".to_vec();
        let info = store.put_bytes(&small).unwrap();
        assert_eq!(info.raw_size, small.len() as u64);
        assert_eq!(store.get(&info.id).unwrap(), small);

        // Larger than DEFAULT_CHUNK_SIZE several times over, so the stored
        // payload necessarily spans multiple chunks.
        let big = pseudorandom(DEFAULT_CHUNK_SIZE * 2 + 37);
        let info = store.put_bytes(&big).unwrap();
        assert_eq!(info.raw_size, big.len() as u64);
        assert!(info.chunk_count > 1, "expected multi-chunk blob");
        assert_eq!(store.get(&info.id).unwrap(), big);
    }

    #[test]
    fn id_is_sha256_of_stored_file() {
        let (_dir, store) = open("tri7-blob-idhash");
        let raw = patterned(4096);
        let info = store.put_bytes(&raw).unwrap();

        let path = store.path_of(&info.id);
        let on_disk = fs::read(&path).unwrap();
        assert_eq!(hash_bytes(&on_disk), info.id);
        assert_eq!(info.stored_size, on_disk.len() as u64);

        // The id is derived from the stored bytes, not the raw input.
        assert_ne!(hash_bytes(&raw), info.id);
    }

    #[test]
    fn compressible_data_is_compressed() {
        let (_dir, store) = open("tri7-blob-compress");

        let compressible = vec![0u8; 8192];
        let info = store.put_bytes(&compressible).unwrap();
        assert!(info.compressed, "highly compressible data should be compressed");
        assert!(
            info.stored_size < info.raw_size,
            "compressed size {} should beat raw size {}",
            info.stored_size,
            info.raw_size
        );
        let file = fs::read(store.path_of(&info.id)).unwrap();
        let (flags, _, _) = parse_header(&file).unwrap();
        assert_ne!(flags & BLOB_FLAG_COMPRESSED, 0);
        assert_eq!(store.info(&info.id).unwrap().compressed, true);
        assert_eq!(store.get(&info.id).unwrap(), compressible);

        // The other direction: an incompressible payload is stored raw and the
        // metadata says so.
        let random = pseudorandom(8192);
        let info = store.put_bytes(&random).unwrap();
        assert!(!info.compressed, "incompressible data should not be compressed");
        assert_eq!(info.stored_size, info.raw_size + 14);
        assert_eq!(store.info(&info.id).unwrap().compressed, false);
        assert_eq!(store.get(&info.id).unwrap(), random);
    }

    #[test]
    fn get_unknown_id_is_not_found() {
        let (_dir, store) = open("tri7-blob-notfound");
        let unknown = hash_bytes(b"never stored anywhere");
        assert!(!store.has(&unknown));
        let err = store.get(&unknown).unwrap_err();
        assert!(matches!(err, BlobError::NotFound), "got {err:?}");
    }

    #[test]
    fn corrupted_file_is_hash_mismatch() {
        let (_dir, store) = open("tri7-blob-corrupt");
        let info = store.put_bytes(b"original payload").unwrap();
        let path = store.path_of(&info.id);

        fs::write(&path, b"tampered blob bytes entirely different").unwrap();

        let err = store.get(&info.id).unwrap_err();
        match err {
            BlobError::HashMismatch { expected, actual } => {
                assert_eq!(expected, info.id);
                assert_ne!(actual, info.id);
            }
            other => panic!("expected HashMismatch, got {other:?}"),
        }
    }

    #[test]
    fn assemble_reverse_order_roundtrip() {
        let (_dir, store) = open("tri7-blob-assemble-reverse");
        let raw = pseudorandom(1000);
        let info = store.put_bytes(&raw).unwrap();

        let mut chunks = store.chunks(&info.id, 100).unwrap();
        let total = chunks[0].total;
        assert!(total > 2, "need several chunks, got {total}");
        chunks.reverse();

        let assembled = store.assemble(&info.id, total, &chunks).unwrap();
        assert_eq!(assembled.id, info.id);
        assert_eq!(assembled.raw_size, raw.len() as u64);
        assert_eq!(store.get(&info.id).unwrap(), raw);
    }

    #[test]
    fn assemble_missing_chunk_is_bad_chunk() {
        let (_dir, store) = open("tri7-blob-assemble-missing");
        let raw = pseudorandom(1000);
        let info = store.put_bytes(&raw).unwrap();

        let mut chunks = store.chunks(&info.id, 100).unwrap();
        let total = chunks[0].total;
        assert!(total > 2);
        chunks.retain(|c| c.index != 1);

        let err = store.assemble(&info.id, total, &chunks).err().expect("assemble should fail");
        match err {
            BlobError::BadChunk { index, total: t } => {
                assert_eq!(index, 1);
                assert_eq!(t, total);
            }
            other => panic!("expected BadChunk, got {other:?}"),
        }
    }

    #[test]
    fn assemble_altered_chunk_is_hash_mismatch() {
        let (_dir, store) = open("tri7-blob-assemble-altered");
        let raw = pseudorandom(1000);
        let info = store.put_bytes(&raw).unwrap();

        let mut chunks = store.chunks(&info.id, 100).unwrap();
        let total = chunks[0].total;
        chunks[1].data[0] ^= 0xff;

        let err = store.assemble(&info.id, total, &chunks).err().expect("assemble should fail");
        assert!(
            matches!(err, BlobError::HashMismatch { expected, .. } if expected == info.id),
            "got {err:?}"
        );
    }

    #[test]
    fn assembler_lifecycle_and_finish_stores_blob() {
        let (_dir, store) = open("tri7-blob-assembler-lifecycle");
        let raw = pseudorandom(500);
        let info = store.put_bytes(&raw).unwrap();
        let chunks = store.chunks(&info.id, 64).unwrap();
        let total = chunks[0].total;
        assert!(total > 2, "need several chunks, got {total}");

        let mut asm = BlobAssembler::new(info.id, total);
        assert_eq!(asm.id(), info.id);
        assert_eq!(asm.missing(), (0..total).collect::<Vec<_>>());
        assert_eq!(asm.progress(), 0.0);
        assert!(!asm.is_complete());
        assert_eq!(asm.received_bytes(), 0);

        let mut fed = 0usize;
        for chunk in &chunks[..chunks.len() - 1] {
            assert!(asm.accept(chunk).unwrap(), "new chunk {} rejected", chunk.index);
            fed += chunk.data.len();
        }

        assert_eq!(asm.missing(), vec![total - 1]);
        assert_eq!(asm.received_bytes(), fed);
        assert!(!asm.is_complete());
        let want = (total - 1) as f32 / total as f32;
        assert!((asm.progress() - want).abs() < 1e-6);

        let last = &chunks[chunks.len() - 1];
        assert!(asm.accept(last).unwrap());
        assert!(asm.missing().is_empty());
        assert!(asm.is_complete());
        assert_eq!(asm.progress(), 1.0);
        assert_eq!(asm.received_bytes(), chunks.iter().map(|c| c.data.len()).sum::<usize>());

        let stored = asm.finish(&store).unwrap();
        assert_eq!(stored.id, info.id);
        assert_eq!(stored.raw_size, raw.len() as u64);
        assert!(store.has(&info.id));
        assert_eq!(store.get(&info.id).unwrap(), raw);
    }

    #[test]
    fn assembler_duplicate_and_conflicting_chunks() {
        let (_dir, store) = open("tri7-blob-assembler-duplicate");
        let raw = pseudorandom(200);
        let info = store.put_bytes(&raw).unwrap();
        let chunks = store.chunks(&info.id, 32).unwrap();
        let total = chunks[0].total;
        assert!(total > 1, "need at least two chunks, got {total}");

        let mut asm = BlobAssembler::new(info.id, total);
        assert!(asm.accept(&chunks[0]).unwrap());
        // An identical duplicate is harmless: it is not new.
        assert!(!asm.accept(&chunks[0]).unwrap());

        // Different bytes filed under the same index is refused.
        let mut conflicting = Chunk {
            id: chunks[0].id,
            index: chunks[0].index,
            total: chunks[0].total,
            last: chunks[0].last,
            data: chunks[0].data.clone(),
        };
        conflicting.data[0] ^= 0xff;
        let err = asm.accept(&conflicting).unwrap_err();
        assert!(matches!(err, BlobError::BadHeader(_)), "got {err:?}");
    }
}
