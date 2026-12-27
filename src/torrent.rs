use std::fs;
use std::path::Path;
use std::process::Command;

use crate::bencode::{self, BValue};
use crate::sha1;

pub const PEER_ID: &[u8; 20] = b"00112233445566778899";

/// Parsed torrent metadata (from either a `.torrent` file or BEP 9 `ut_metadata`).
#[derive(Debug, Clone)]
pub struct TorrentMeta {
    pub tracker_url: String,
    pub length: usize,
    pub piece_length: usize,
    pub info_hash: [u8; 20],
    pub piece_hashes: Vec<[u8; 20]>,
}

impl TorrentMeta {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path)
            .map_err(|e| format!("failed to read torrent file {}: {e}", path.display()))?;
        let root = bencode::decode(&bytes)?;
        let tracker_url = root
            .get("announce")
            .and_then(BValue::as_str)
            .ok_or("missing announce URL")?
            .to_string();
        let info = root.get("info").ok_or("missing info dictionary")?;
        Self::from_info_dict(tracker_url, info)
    }

    pub fn from_info_dict(tracker_url: String, info: &BValue) -> Result<Self, String> {
        let length = info
            .get("length")
            .and_then(BValue::as_int)
            .ok_or("missing info.length")? as usize;
        let piece_length = info
            .get("piece length")
            .and_then(BValue::as_int)
            .ok_or("missing info.piece length")? as usize;
        let pieces_raw = info
            .get("pieces")
            .and_then(BValue::as_bytes)
            .ok_or("missing info.pieces")?;
        if pieces_raw.len() % 20 != 0 {
            return Err("invalid pieces length".to_string());
        }
        let mut piece_hashes = Vec::with_capacity(pieces_raw.len() / 20);
        for chunk in pieces_raw.chunks_exact(20) {
            let mut h = [0u8; 20];
            h.copy_from_slice(chunk);
            piece_hashes.push(h);
        }
        let info_hash = sha1::sha1(&info.encode());
        Ok(Self {
            tracker_url,
            length,
            piece_length,
            info_hash,
            piece_hashes,
        })
    }

    pub fn piece_size(&self, piece_index: usize) -> usize {
        let offset = piece_index * self.piece_length;
        (self.length - offset).min(self.piece_length)
    }
}

/// Parsed BitTorrent magnet link (`xt=urn:btih:...` and `tr=...`).
#[derive(Debug, Clone)]
pub struct MagnetLink {
    pub info_hash: [u8; 20],
    pub tracker_url: String,
}

impl MagnetLink {
    pub fn parse(uri: &str) -> Result<Self, String> {
        let query = uri
            .strip_prefix("magnet:?")
            .ok_or_else(|| "invalid magnet URI: missing 'magnet:?'".to_string())?;
        let mut info_hash_hex: Option<String> = None;
        let mut tracker_url: Option<String> = None;

        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "xt" => {
                        if let Some(hex) = v.strip_prefix("urn:btih:") {
                            info_hash_hex = Some(hex.to_string());
                        }
                    }
                    "tr" => {
                        tracker_url = Some(percent_decode(v)?);
                    }
                    _ => {}
                }
            }
        }

        let hex = info_hash_hex.ok_or("magnet link missing xt=urn:btih:<hash>")?;
        let hash_vec = sha1::from_hex(&hex)?;
        if hash_vec.len() != 20 {
            return Err("magnet info hash must be 20 bytes".to_string());
        }
        let mut info_hash = [0u8; 20];
        info_hash.copy_from_slice(&hash_vec);

        Ok(Self {
            info_hash,
            tracker_url: tracker_url.unwrap_or_default(),
        })
    }
}

/// Discover `ip:port` peers from an HTTP tracker using compact mode (`compact=1`).
pub fn discover_peers(
    tracker_url: &str,
    info_hash: &[u8; 20],
    left: usize,
) -> Result<Vec<String>, String> {
    let sep = if tracker_url.contains('?') { '&' } else { '?' };
    let url = format!(
        "{tracker_url}{sep}info_hash={}&peer_id={}&port=6881&uploaded=0&downloaded=0&left={left}&compact=1",
        percent_encode(info_hash),
        std::str::from_utf8(PEER_ID).unwrap()
    );

    let out = Command::new("curl")
        .args(["-sS", "-f", "-L", &url])
        .output()
        .map_err(|e| format!("failed to run curl for tracker: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "tracker request failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let resp = bencode::decode(&out.stdout)?;
    let peers_raw = resp
        .get("peers")
        .and_then(BValue::as_bytes)
        .ok_or("tracker response missing compact peers bytes")?;

    let mut peers = Vec::new();
    for chunk in peers_raw.chunks_exact(6) {
        let port = u16::from_be_bytes([chunk[4], chunk[5]]);
        peers.push(format!(
            "{}.{}.{}.{}:{port}",
            chunk[0], chunk[1], chunk[2], chunk[3]
        ));
    }
    Ok(peers)
}

fn percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

fn percent_decode(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|e| e.to_string())?;
            let val = u8::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
            out.push(val);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|e| e.to_string())
}
