use std::env;
use std::fs;
use std::path::Path;
use std::process;

use codecrafters_bittorrent::bencode;
use codecrafters_bittorrent::peer::{self, PeerConn};
use codecrafters_bittorrent::sha1;
use codecrafters_bittorrent::torrent::{discover_peers, MagnetLink, TorrentMeta};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: codecrafters-bittorrent <command> [<args>]");
        process::exit(1);
    }

    let res = match args[1].as_str() {
        "decode" => cmd_decode(&args[2..]),
        "info" => cmd_info(&args[2..]),
        "peers" => cmd_peers(&args[2..]),
        "handshake" => cmd_handshake(&args[2..]),
        "download_piece" => cmd_download_piece(&args[2..]),
        "download" => cmd_download(&args[2..]),
        "magnet_parse" => cmd_magnet_parse(&args[2..]),
        "magnet_handshake" => cmd_magnet_handshake(&args[2..]),
        "magnet_info" => cmd_magnet_info(&args[2..]),
        "magnet_download_piece" => cmd_magnet_download_piece(&args[2..]),
        "magnet_download" => cmd_magnet_download(&args[2..]),
        other => Err(format!("unknown command: {other}")),
    };

    if let Err(e) = res {
        eprintln!("error: {e}");
        process::exit(1);
    }
}

fn cmd_decode(args: &[String]) -> Result<(), String> {
    let raw = args.first().ok_or("usage: decode <bencoded>")?;
    let val = bencode::decode(raw.as_bytes())?;
    println!("{}", val.to_json());
    Ok(())
}

fn print_meta(meta: &TorrentMeta) {
    println!("Tracker URL: {}", meta.tracker_url);
    println!("Length: {}", meta.length);
    println!("Info Hash: {}", sha1::to_hex(&meta.info_hash));
    println!("Piece Length: {}", meta.piece_length);
    println!("Piece Hashes:");
    for h in &meta.piece_hashes {
        println!("{}", sha1::to_hex(h));
    }
}

fn cmd_info(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("usage: info <torrent>")?;
    let meta = TorrentMeta::from_file(Path::new(path))?;
    print_meta(&meta);
    Ok(())
}

fn cmd_peers(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("usage: peers <torrent>")?;
    let meta = TorrentMeta::from_file(Path::new(path))?;
    for p in discover_peers(&meta.tracker_url, &meta.info_hash, meta.length)? {
        println!("{p}");
    }
    Ok(())
}

fn cmd_handshake(args: &[String]) -> Result<(), String> {
    if args.len() != 2 {
        return Err("usage: handshake <torrent> <peer_ip:port>".to_string());
    }
    let meta = TorrentMeta::from_file(Path::new(&args[0]))?;
    let conn = PeerConn::connect(&args[1], &meta.info_hash, false)?;
    println!("Peer ID: {}", sha1::to_hex(&conn.peer_id));
    Ok(())
}

fn cmd_download_piece(args: &[String]) -> Result<(), String> {
    if args.len() != 4 || args[0] != "-o" {
        return Err("usage: download_piece -o <out> <torrent> <piece_index>".to_string());
    }
    let out_path = &args[1];
    let meta = TorrentMeta::from_file(Path::new(&args[2]))?;
    let piece_idx: usize = args[3]
        .parse()
        .map_err(|_| format!("invalid piece index: {}", args[3]))?;
    let peers = discover_peers(&meta.tracker_url, &meta.info_hash, meta.length)?;
    let peer = peers.first().ok_or("no peers returned by tracker")?;
    let mut conn = PeerConn::connect(peer, &meta.info_hash, false)?;
    let data = conn.download_piece(
        piece_idx,
        meta.piece_size(piece_idx),
        &meta.piece_hashes[piece_idx],
    )?;
    fs::write(out_path, &data).map_err(|e| e.to_string())?;
    Ok(())
}

fn cmd_download(args: &[String]) -> Result<(), String> {
    if args.len() != 3 || args[0] != "-o" {
        return Err("usage: download -o <out> <torrent>".to_string());
    }
    let out_path = &args[1];
    let meta = TorrentMeta::from_file(Path::new(&args[2]))?;
    let peers = discover_peers(&meta.tracker_url, &meta.info_hash, meta.length)?;
    let data = peer::download_all_pieces(&meta, &peers)?;
    fs::write(out_path, &data).map_err(|e| e.to_string())?;
    Ok(())
}

fn cmd_magnet_parse(args: &[String]) -> Result<(), String> {
    let uri = args.first().ok_or("usage: magnet_parse <magnet_link>")?;
    let magnet = MagnetLink::parse(uri)?;
    println!("Tracker URL: {}", magnet.tracker_url);
    println!("Info Hash: {}", sha1::to_hex(&magnet.info_hash));
    Ok(())
}

fn cmd_magnet_handshake(args: &[String]) -> Result<(), String> {
    let uri = args.first().ok_or("usage: magnet_handshake <magnet_link>")?;
    let magnet = MagnetLink::parse(uri)?;
    let peers = discover_peers(&magnet.tracker_url, &magnet.info_hash, 999)?;
    let peer = peers.first().ok_or("no peers returned by tracker")?;
    let mut conn = PeerConn::connect(peer, &magnet.info_hash, true)?;
    println!("Peer ID: {}", sha1::to_hex(&conn.peer_id));
    if let Some(ut_meta_id) = conn.extension_handshake()? {
        println!("Peer Metadata Extension ID: {ut_meta_id}");
    }
    Ok(())
}

fn resolve_magnet_meta(uri: &str) -> Result<(TorrentMeta, PeerConn), String> {
    let magnet = MagnetLink::parse(uri)?;
    let peers = discover_peers(&magnet.tracker_url, &magnet.info_hash, 999)?;
    let peer = peers.first().ok_or("no peers returned by tracker")?;
    let mut conn = PeerConn::connect(peer, &magnet.info_hash, true)?;
    let ut_meta_id = conn
        .extension_handshake()?
        .ok_or("peer does not support ut_metadata")?;
    let info_dict = conn.fetch_metadata(ut_meta_id, &magnet.info_hash)?;
    let meta = TorrentMeta::from_info_dict(magnet.tracker_url, &info_dict)?;
    Ok((meta, conn))
}

fn cmd_magnet_info(args: &[String]) -> Result<(), String> {
    let uri = args.first().ok_or("usage: magnet_info <magnet_link>")?;
    let (meta, _) = resolve_magnet_meta(uri)?;
    print_meta(&meta);
    Ok(())
}

fn cmd_magnet_download_piece(args: &[String]) -> Result<(), String> {
    if args.len() != 4 || args[0] != "-o" {
        return Err("usage: magnet_download_piece -o <out> <magnet_link> <piece_index>".to_string());
    }
    let out_path = &args[1];
    let (meta, mut conn) = resolve_magnet_meta(&args[2])?;
    let piece_idx: usize = args[3]
        .parse()
        .map_err(|_| format!("invalid piece index: {}", args[3]))?;
    let data = conn.download_piece(
        piece_idx,
        meta.piece_size(piece_idx),
        &meta.piece_hashes[piece_idx],
    )?;
    fs::write(out_path, &data).map_err(|e| e.to_string())?;
    Ok(())
}

fn cmd_magnet_download(args: &[String]) -> Result<(), String> {
    if args.len() != 3 || args[0] != "-o" {
        return Err("usage: magnet_download -o <out> <magnet_link>".to_string());
    }
    let out_path = &args[1];
    let (meta, mut conn) = resolve_magnet_meta(&args[2])?;
    let mut full = Vec::with_capacity(meta.length);
    for i in 0..meta.piece_hashes.len() {
        let data = conn.download_piece(i, meta.piece_size(i), &meta.piece_hashes[i])?;
        full.extend_from_slice(&data);
    }
    fs::write(out_path, &full).map_err(|e| e.to_string())?;
    Ok(())
}
