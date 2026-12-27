use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;

use codecrafters_bittorrent::bencode::BValue;
use codecrafters_bittorrent::peer::PeerConn;
use codecrafters_bittorrent::sha1;
use codecrafters_bittorrent::torrent::TorrentMeta;

fn run_bt(args: &[&str]) -> String {
    let bin = env!("CARGO_BIN_EXE_codecrafters-bittorrent");
    let out = Command::new(bin)
        .args(args)
        .output()
        .expect("failed to run codecrafters-bittorrent");
    assert!(
        out.status.success(),
        "bt {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn bencode_decode_and_magnet_parse() {
    assert_eq!(run_bt(&["decode", "5:hello"]).trim(), "\"hello\"");
    assert_eq!(run_bt(&["decode", "i-52e"]).trim(), "-52");
    assert_eq!(run_bt(&["decode", "l5:helloi52ee"]).trim(), "[\"hello\",52]");
    assert_eq!(
        run_bt(&["decode", "d3:foo3:bar5:helloi52ee"]).trim(),
        "{\"foo\":\"bar\",\"hello\":52}"
    );

    let magnet = "magnet:?xt=urn:btih:ad42ce8109f54c99613ce38f9b4d87e70f24a165&dn=magnet1.gif&tr=http%3A%2F%2Fbittorrent-test-tracker.codecrafters.io%2Fannounce";
    let out = run_bt(&["magnet_parse", magnet]);
    assert!(out.contains("Tracker URL: http://bittorrent-test-tracker.codecrafters.io/announce\n"));
    assert!(out.contains("Info Hash: ad42ce8109f54c99613ce38f9b4d87e70f24a165\n"));
}

#[test]
fn torrent_info_and_peer_handshake_plus_piece_download() {
    let piece_bytes = b"hello bittorrent piece payload!!".to_vec();
    let piece_hash = sha1::sha1(&piece_bytes);

    let mut info = BTreeMap::new();
    info.insert(b"length".to_vec(), BValue::Int(piece_bytes.len() as i64));
    info.insert(b"name".to_vec(), BValue::Bytes(b"sample.txt".to_vec()));
    info.insert(b"piece length".to_vec(), BValue::Int(16384));
    info.insert(b"pieces".to_vec(), BValue::Bytes(piece_hash.to_vec()));

    let mut root = BTreeMap::new();
    root.insert(
        b"announce".to_vec(),
        BValue::Bytes(b"http://tracker.local/announce".to_vec()),
    );
    root.insert(b"info".to_vec(), BValue::Dict(info));

    let torrent_path =
        std::env::temp_dir().join(format!("cc_bt_test_{}.torrent", std::process::id()));
    fs::write(&torrent_path, BValue::Dict(root).encode()).unwrap();

    let meta = TorrentMeta::from_file(&torrent_path).unwrap();
    let info_out = run_bt(&["info", torrent_path.to_str().unwrap()]);
    assert!(info_out.contains("Tracker URL: http://tracker.local/announce\n"));
    assert!(info_out.contains(&format!("Length: {}\n", piece_bytes.len())));
    assert!(info_out.contains(&format!("Info Hash: {}\n", sha1::to_hex(&meta.info_hash))));
    assert!(info_out.contains(&format!("{}\n", sha1::to_hex(&piece_hash))));

    // Spin up a mock BitTorrent peer and test handshake + piece download
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = meta.info_hash;
    let piece_clone = piece_bytes.clone();

    thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut hs = [0u8; 68];
        sock.read_exact(&mut hs).unwrap();
        assert_eq!(&hs[28..48], &info_hash);

        let mut reply = [0u8; 68];
        reply[0] = 19;
        reply[1..20].copy_from_slice(b"BitTorrent protocol");
        reply[28..48].copy_from_slice(&info_hash);
        reply[48..68].copy_from_slice(b"11223344556677889900");
        sock.write_all(&reply).unwrap();

        // Send bitfield (id 5)
        sock.write_all(&[0, 0, 0, 2, 5, 0x80]).unwrap();
        // Expect interested (id 2)
        let mut interested = [0u8; 5];
        sock.read_exact(&mut interested).unwrap();
        assert_eq!(interested[4], 2);
        // Send unchoke (id 1)
        sock.write_all(&[0, 0, 0, 1, 1]).unwrap();
        // Expect request (id 6)
        let mut req = [0u8; 17];
        sock.read_exact(&mut req).unwrap();
        assert_eq!(req[4], 6);
        // Send piece (id 7)
        let msg_len = (9 + piece_clone.len()) as u32;
        sock.write_all(&msg_len.to_be_bytes()).unwrap();
        sock.write_all(&[7]).unwrap();
        sock.write_all(&0u32.to_be_bytes()).unwrap();
        sock.write_all(&0u32.to_be_bytes()).unwrap();
        sock.write_all(&piece_clone).unwrap();
        sock.flush().unwrap();
    });

    let mut conn = PeerConn::connect(&addr.to_string(), &meta.info_hash, false).unwrap();
    assert_eq!(&conn.peer_id, b"11223344556677889900");
    let downloaded = conn
        .download_piece(0, piece_bytes.len(), &piece_hash)
        .unwrap();
    assert_eq!(downloaded, piece_bytes);

    let _ = fs::remove_file(&torrent_path);
}
