//! clone-cdc：块设备级 CDC 增量同传小工具（静态编译后放进 initramfs 与母机）。
//!
//! 用法：
//!   clone-cdc index <device> <out.idx> [label]
//!   clone-cdc pack  <device> <in.idx> <chunk_dir>
//!   clone-cdc verify <device> <in.idx>
//!   clone-cdc apply <delta_file> <pidx>=<device>[:<local.idx>] ...

use anyhow::{bail, Context, Result};
use clone_server::cdc::{
    apply_delta_package, build_index, pack_chunks, read_index_file, sha256_hex, CdcParams,
};
use sha2::Digest;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};

fn cmd_index(device: &str, out: &str, label: &str) -> Result<()> {
    let mut src = std::fs::File::open(device)
        .with_context(|| format!("open device {}", device))?;
    let mut dst = std::fs::File::create(out)?;
    let chunks = build_index(&mut src, &mut dst, label, &CdcParams::default())?;
    println!("indexed {} chunks from {} -> {}", chunks.len(), device, out);
    Ok(())
}

fn cmd_pack(device: &str, idx: &str, store: &str) -> Result<()> {
    let (_, chunks) = read_index_file(std::path::Path::new(idx))?;
    let mut src = std::fs::File::open(device)?;
    let dir = std::path::Path::new(store);
    std::fs::create_dir_all(dir)?;
    let stored = pack_chunks(&mut src, &chunks, dir)?;
    println!("packed {} chunks ({} new) into {}", chunks.len(), stored, store);
    Ok(())
}

fn cmd_verify(device: &str, idx: &str) -> Result<()> {
    let (header, chunks) = read_index_file(std::path::Path::new(idx))?;
    let mut src = std::fs::File::open(device)?;
    let mut pos = 0u64;
    let mut hasher = sha2::Sha256::new();
    for c in &chunks {
        if c.offset != pos {
            bail!("index offset gap at {}", pos);
        }
        let mut buf = vec![0u8; c.length as usize];
        src.read_exact(&mut buf)?;
        let sha = sha256_hex(&buf);
        if sha != c.sha256 {
            bail!("chunk at {} mismatch: {} != {}", c.offset, sha, c.sha256);
        }
        hasher.update(&buf);
        pos += c.length;
    }
    let actual = clone_server::cdc::hex_encode(&hasher.finalize());
    if actual != header.sha256 {
        bail!("whole file sha256 mismatch: {} != {}", actual, header.sha256);
    }
    println!("verify OK: {} chunks, sha256={}", chunks.len(), actual);
    Ok(())
}

fn cmd_apply(delta: &str, targets: &[String]) -> Result<()> {
    let mut local: HashMap<u32, HashSet<String>> = HashMap::new();
    let mut devices: HashMap<u32, std::fs::File> = HashMap::new();
    for spec in targets {
        let mut parts = spec.splitn(3, '=');
        let pidx: u32 = parts.next().context("expected <pidx>=<device>")?.parse()?;
        let rest = parts.next().context("expected <pidx>=<device>")?;
        let mut dv = rest.splitn(2, ':');
        let path = dv.next().context("missing device path")?;
        let idx_path = dv.next();
        let dev = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .with_context(|| format!("open device {}", path))?;
        devices.insert(pidx, dev);
        let hashes = match idx_path {
            Some(p) => {
                let (_, chunks) = read_index_file(std::path::Path::new(p))?;
                chunks.into_iter().map(|c| c.sha256).collect::<HashSet<_>>()
            }
            None => HashSet::new(),
        };
        local.insert(pidx, hashes);
    }
    let mut reader = BufReader::new(std::fs::File::open(delta)?);
    let (applied, skipped, bytes) = apply_delta_package(&mut reader, &local, &devices)?;
    println!(
        "apply OK: applied={} skipped={} bytes={}",
        applied, skipped, bytes
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        bail!(
            "usage: clone-cdc <index|pack|verify|apply> ...\n  index <device> <out.idx> [label]\n  pack  <device> <in.idx> <chunk_dir>\n  verify <device> <in.idx>\n  apply <delta_file> <pidx>=<device>[:<local.idx>] ..."
        );
    }
    match args[1].as_str() {
        "index" => {
            if args.len() < 4 {
                bail!("usage: clone-cdc index <device> <out.idx> [label]");
            }
            cmd_index(&args[2], &args[3], args.get(4).map(|s| s.as_str()).unwrap_or("device"))
        }
        "pack" => {
            if args.len() < 5 {
                bail!("usage: clone-cdc pack <device> <in.idx> <chunk_dir>");
            }
            cmd_pack(&args[2], &args[3], &args[4])
        }
        "verify" => {
            if args.len() < 4 {
                bail!("usage: clone-cdc verify <device> <in.idx>");
            }
            cmd_verify(&args[2], &args[3])
        }
        "apply" => {
            if args.len() < 4 {
                bail!("usage: clone-cdc apply <delta_file> <pidx>=<device>[:<local.idx>] ...");
            }
            cmd_apply(&args[2], &args[3..])
        }
        other => bail!("unknown command: {}", other),
    }
}
