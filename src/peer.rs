use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::bencode::{self, BValue};
use crate::sha1;
use crate::torrent::{TorrentMeta, PEER_ID};

const BLOCK_SIZE: usize = 16 * 1024;

pub struct PeerConn {
    stream: TcpStream,
    pub peer_id: [u8; 20],
    pub supports_extensions: bool,
    unchoked: bool,
    saw_bitfield: bool,
}

impl PeerConn {
    pub fn connect(
        addr: &str,
        info_hash: &[u8; 20],
        enable_extensions: bool,
    ) -> Result<Self, String> {
        let mut stream = TcpStream::connect(addr)
            .map_err(|e| format!("failed to connect to peer {addr}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let mut handshake = [0u8; 68];
        handshake[0] = 19;
        handshake[1..20].copy_from_slice(b"BitTorrent protocol");
        if enable_extensions {
            handshake[25] = 0x10;
        }
        handshake[28..48].copy_from_slice(info_hash);
        handshake[48..68].copy_from_slice(PEER_ID);

        stream
            .write_all(&handshake)
            .and_then(|_| stream.flush())
            .map_err(|e| format!("handshake write failed: {e}"))?;

        let mut reply = [0u8; 68];
        stream
            .read_exact(&mut reply)
            .map_err(|e| format!("handshake read failed: {e}"))?;

        if reply[0] != 19 || &reply[1..20] != b"BitTorrent protocol" {
            return Err("invalid BitTorrent handshake response".to_string());
        }

        let mut peer_id = [0u8; 20];
        peer_id.copy_from_slice(&reply[48..68]);
        let supports_extensions = (reply[25] & 0x10) != 0;

        Ok(Self {
            stream,
            peer_id,
            supports_extensions,
            unchoked: false,
            saw_bitfield: false,
        })
    }

    pub fn send_message(&mut self, msg_id: u8, payload: &[u8]) -> Result<(), String> {
        let len = (1 + payload.len()) as u32;
        self.stream
            .write_all(&len.to_be_bytes())
            .map_err(|e| e.to_string())?;
        self.stream
            .write_all(&[msg_id])
            .map_err(|e| e.to_string())?;
        if !payload.is_empty() {
            self.stream.write_all(payload).map_err(|e| e.to_string())?;
        }
        self.stream.flush().map_err(|e| e.to_string())
    }

    pub fn read_message(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            let mut len_buf = [0u8; 4];
            self.stream
                .read_exact(&mut len_buf)
                .map_err(|e| format!("failed reading message length: {e}"))?;
            let len = u32::from_be_bytes(len_buf) as usize;
            if len == 0 {
                continue; // keep-alive
            }
            let mut body = vec![0u8; len];
            self.stream
                .read_exact(&mut body)
                .map_err(|e| format!("failed reading message body: {e}"))?;
            let msg_id = body[0];
            let payload = body[1..].to_vec();
            if msg_id == 5 {
                self.saw_bitfield = true;
            } else if msg_id == 1 {
                self.unchoked = true;
            }
            return Ok((msg_id, payload));
        }
    }

    /// Perform BEP 10 extension handshake and return the peer's `ut_metadata` extension ID.
    pub fn extension_handshake(&mut self) -> Result<Option<u8>, String> {
        if !self.supports_extensions {
            return Ok(None);
        }

        // Wait for initial bitfield if peer sends one first, or extension handshake directly.
        let mut ext_payload = vec![0u8]; // ext_msg_id = 0 (handshake)
        let mut m = BTreeMap::new();
        m.insert(b"ut_metadata".to_vec(), BValue::Int(1));
        let mut dict = BTreeMap::new();
        dict.insert(b"m".to_vec(), BValue::Dict(m));
        ext_payload.extend_from_slice(&BValue::Dict(dict).encode());

        // Send our extension handshake.
        self.send_message(20, &ext_payload)?;

        // Read messages until we receive peer's extension handshake (msg_id=20, ext_id=0).
        loop {
            let (msg_id, payload) = self.read_message()?;
            if msg_id == 20 && !payload.is_empty() && payload[0] == 0 {
                let decoded = bencode::decode(&payload[1..])?;
                let ut_meta = decoded
                    .get("m")
                    .and_then(|m| m.get("ut_metadata"))
                    .and_then(BValue::as_int)
                    .map(|v| v as u8);
                return Ok(ut_meta);
            }
        }
    }

    /// Fetch the bencoded `info` dictionary via BEP 9 `ut_metadata` and verify its SHA-1.
    pub fn fetch_metadata(
        &mut self,
        peer_ut_metadata_id: u8,
        expected_info_hash: &[u8; 20],
    ) -> Result<BValue, String> {
        let mut raw_meta = Vec::new();
        let mut piece_idx: i64 = 0;

        loop {
            let mut req_dict = BTreeMap::new();
            req_dict.insert(b"msg_type".to_vec(), BValue::Int(0));
            req_dict.insert(b"piece".to_vec(), BValue::Int(piece_idx));
            let mut payload = vec![peer_ut_metadata_id];
            payload.extend_from_slice(&BValue::Dict(req_dict).encode());
            self.send_message(20, &payload)?;

            loop {
                let (msg_id, resp) = self.read_message()?;
                if msg_id == 20 && !resp.is_empty() {
                    let (hdr, consumed) = bencode::decode_prefix(&resp[1..])?;
                    let msg_type = hdr.get("msg_type").and_then(BValue::as_int).unwrap_or(-1);
                    if msg_type == 1 {
                        let total_size =
                            hdr.get("total_size").and_then(BValue::as_int).unwrap_or(0) as usize;
                        raw_meta.extend_from_slice(&resp[1 + consumed..]);
                        if total_size == 0 || raw_meta.len() >= total_size {
                            if sha1::sha1(&raw_meta) != *expected_info_hash {
                                return Err("fetched metadata SHA-1 mismatch".to_string());
                            }
                            return bencode::decode(&raw_meta);
                        }
                        piece_idx += 1;
                        break;
                    }
                }
            }
        }
    }

    /// Ensure we have sent `interested` and received `unchoke`.
    pub fn ensure_unchoked(&mut self) -> Result<(), String> {
        if self.unchoked {
            return Ok(());
        }
        if !self.saw_bitfield {
            // Read initial bitfield if sent by peer.
            let (id, _) = self.read_message()?;
            if id == 1 {
                return Ok(());
            }
        }
        self.send_message(2, &[])?; // interested
        while !self.unchoked {
            let (id, _) = self.read_message()?;
            if id == 1 {
                break;
            }
        }
        Ok(())
    }

    /// Download a single piece with pipelined 16 KiB block requests and verify its SHA-1.
    pub fn download_piece(
        &mut self,
        piece_index: usize,
        piece_len: usize,
        expected_hash: &[u8; 20],
    ) -> Result<Vec<u8>, String> {
        self.ensure_unchoked()?;

        let mut blocks: Vec<(usize, usize)> = Vec::new();
        let mut offset = 0;
        while offset < piece_len {
            let blen = BLOCK_SIZE.min(piece_len - offset);
            blocks.push((offset, blen));
            offset += blen;
        }

        // Pipeline all block requests for this piece.
        for &(begin, blen) in &blocks {
            let mut req = [0u8; 12];
            req[0..4].copy_from_slice(&(piece_index as u32).to_be_bytes());
            req[4..8].copy_from_slice(&(begin as u32).to_be_bytes());
            req[8..12].copy_from_slice(&(blen as u32).to_be_bytes());
            self.send_message(6, &req)?;
        }

        let mut piece_data = vec![0u8; piece_len];
        let mut received_blocks = 0usize;
        while received_blocks < blocks.len() {
            let (msg_id, payload) = self.read_message()?;
            if msg_id == 7 && payload.len() >= 8 {
                let idx = u32::from_be_bytes(payload[0..4].try_into().unwrap()) as usize;
                let begin = u32::from_be_bytes(payload[4..8].try_into().unwrap()) as usize;
                let block = &payload[8..];
                if idx == piece_index && begin + block.len() <= piece_len {
                    piece_data[begin..begin + block.len()].copy_from_slice(block);
                    received_blocks += 1;
                }
            }
        }

        if sha1::sha1(&piece_data) != *expected_hash {
            return Err(format!("piece {piece_index} SHA-1 verification failed"));
        }
        Ok(piece_data)
    }
}

/// Download all pieces of `meta` from the first responsive peer and return the complete file bytes.
pub fn download_all_pieces(meta: &TorrentMeta, peers: &[String]) -> Result<Vec<u8>, String> {
    let mut last_err = "no peers available".to_string();
    for peer in peers {
        match PeerConn::connect(peer, &meta.info_hash, false) {
            Ok(mut conn) => {
                let mut full = Vec::with_capacity(meta.length);
                let mut ok = true;
                for i in 0..meta.piece_hashes.len() {
                    let plen = meta.piece_size(i);
                    match conn.download_piece(i, plen, &meta.piece_hashes[i]) {
                        Ok(data) => full.extend_from_slice(&data),
                        Err(e) => {
                            last_err = e;
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    return Ok(full);
                }
            }
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}
