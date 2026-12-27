//! 块设备级 CDC（内容定义分块）增量同传核心。
//!
//! 借鉴 FOG Project 的 `ImageChunker.php`（gear hash + 流式 `.idx` + 差异块复用），
//! 但把切分对象从「已压缩的 partclone 镜像文件」改为「裸分区块设备」，并把块长放大
//! 到适合 PXE initramfs 全盘扫描的尺度：
//!
//! - gear 表：`gear[i] = sha256("fog-cdc-v1-" || i.to_be_bytes())[0..4]`（大端）
//! - 逐字节滚动 `h = ((h << 1) + gear[byte]) & 0xffffffff`
//! - 只在 512 字节对齐边界检查切点，且当前块长度 >= MIN_SIZE：
//!   `(h & ((1 << MASK_BITS) - 1)) == 0` 时切块；达到 MAX_SIZE 强制切块
//! - MASK_BITS = 12，每 512 字节一次判定 → 平均块长 512 * 4096 = 2 MiB
//! - MIN_SIZE = 1 MiB，MAX_SIZE = 4 MiB
//!
//! 因为切点由内容决定，新增文件导致 partclone 稀疏块表后移时，只有改动波及的
//! 少数 CDC 块哈希变化，后续块会在至多 MAX_SIZE 内重新同步，不会整盘失效。
//! 512 字节对齐保证写回块设备时不会撕裂扇区。

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::sync::OnceLock;

pub const FORMAT: u32 = 2;
pub const SEED: &[u8] = b"fog-cdc-v1-";
pub const MASK_BITS: u32 = 12;
pub const MIN_SIZE: u64 = 1024 * 1024;
pub const MAX_SIZE: u64 = 4 * 1024 * 1024;
pub const ALIGN: u64 = 512;
pub const ZERO_SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";
pub const INDEX_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const DELTA_MAGIC: &[u8; 10] = b"CLONEDEL1\n";
pub const DELTA_VERSION: u32 = 3;
pub const BUFFER_SIZE: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdcParams {
    pub seed: String,
    pub mask_bits: u32,
    pub min_size: u64,
    pub max_size: u64,
    pub align: u64,
}

impl Default for CdcParams {
    fn default() -> Self {
        Self {
            seed: String::from_utf8_lossy(SEED).to_string(),
            mask_bits: MASK_BITS,
            min_size: MIN_SIZE,
            max_size: MAX_SIZE,
            align: ALIGN,
        }
    }
}

impl CdcParams {
    pub fn validate(&self) -> Result<()> {
        if self.seed.as_bytes() != SEED {
            bail!("unsupported CDC seed: {}", self.seed);
        }
        if self.mask_bits != MASK_BITS
            || self.min_size != MIN_SIZE
            || self.max_size != MAX_SIZE
            || self.align != ALIGN
        {
            bail!("unsupported CDC parameters: {:?}", self);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdxHeader {
    pub format: u32,
    pub params: CdcParams,
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub offset: u64,
    pub length: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaHeader {
    pub format: u32,
    pub version: u32,
    pub target_version: String,
    pub params: CdcParams,
    pub total_chunks: u64,
    pub missing_chunks: u64,
    pub extents: u64,
}

#[derive(Debug, Clone)]
pub struct DeltaRecord {
    pub partition_index: u32,
    pub offset: u64,
    pub length: u32,
    pub sha256: String,
    pub data: Vec<u8>,
}

pub fn gear_table() -> &'static [u32; 256] {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for i in 0..256usize {
            let mut h = Sha256::new();
            h.update(SEED);
            h.update((i as u32).to_be_bytes());
            let d = h.finalize();
            t[i] = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
        }
        t
    })
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex_encode(&h.finalize())
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(s: &str) -> Result<[u8; 32]> {
    if s.len() != 64 {
        bail!("invalid sha256 length: {}", s.len());
    }
    let b = s.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = (b[2 * i] as char).to_digit(16).context("invalid hex")?;
        let lo = (b[2 * i + 1] as char).to_digit(16).context("invalid hex")?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Ok(out)
}

/// 对可读源（块设备或普通文件）按 CDC 切块并流式回调，不在内存保存全盘数据。
pub fn for_each_chunk<R: Read>(
    reader: &mut R,
    params: &CdcParams,
    mut on_chunk: impl FnMut(&[u8], u64, &str) -> Result<()>,
) -> Result<u64> {
    params.validate()?;
    let gear = gear_table();
    let mask = (1u64 << params.mask_bits) - 1;
    let mut buf = vec![0u8; BUFFER_SIZE];
    let mut chunk: Vec<u8> = Vec::with_capacity(params.max_size as usize);
    let mut chunk_start: u64 = 0;
    let mut h: u32 = 0;
    let mut total: u64 = 0;

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let mut p = 0usize;
        while p < n {
            // 块长 < MIN_SIZE - ALIGN 时整段跳过，不滚动 hash（与 FOG 一致，省 CPU）
            if (chunk.len() as u64) < params.min_size.saturating_sub(params.align) {
                let room = (params.min_size - params.align - chunk.len() as u64) as usize;
                let skip = room.min(n - p);
                chunk.extend_from_slice(&buf[p..p + skip]);
                p += skip;
                continue;
            }
            let room = params.max_size.saturating_sub(chunk.len() as u64) as usize;
            let stop = (p + room.min(n - p)).min(n);
            let mut q = p;
            let mut cut = false;
            // 按 ALIGN 粒度推进：只有落在 512 字节边界的字节才可能是切点
            while q < stop {
                let abs = chunk_start + chunk.len() as u64 + (q - p) as u64;
                let step = if abs % params.align == 0 {
                    params.align as usize
                } else {
                    (params.align - abs % params.align) as usize
                };
                let end = (q + step).min(stop);
                for &b in &buf[q..end] {
                    h = h.wrapping_shl(1).wrapping_add(gear[b as usize]);
                }
                q = end;
                let chunk_len = chunk.len() as u64 + (q - p) as u64;
                let abs_end = chunk_start + chunk_len;
                if abs_end % params.align == 0
                    && (chunk_len >= params.min_size && (h as u64 & mask) == 0
                        || chunk_len >= params.max_size)
                {
                    chunk.extend_from_slice(&buf[p..q]);
                    let sha = sha256_hex(&chunk);
                    on_chunk(&chunk, chunk_start, &sha)?;
                    total += chunk_len;
                    chunk_start += chunk_len;
                    chunk.clear();
                    h = 0;
                    p = q;
                    cut = true;
                    break;
                }
            }
            if p < stop {
                if cut {
                    for &b in &buf[p..stop] {
                        h = h.wrapping_shl(1).wrapping_add(gear[b as usize]);
                    }
                }
                chunk.extend_from_slice(&buf[p..stop]);
                p = stop;
            }
        }
    }
    if !chunk.is_empty() {
        let sha = sha256_hex(&chunk);
        on_chunk(&chunk, chunk_start, &sha)?;
        total += chunk.len() as u64;
    }
    Ok(total)
}

/// 生成 FOG 风格的 `.idx` 流式索引：首行 JSON 头（hash 为 64 个 0 占位）+ 每行
/// `<offset> <length> <sha256>`。完成后回填首行 sha256，写入长度不变。
pub fn build_index<R: Read + Seek, W: Write + Seek>(
    reader: &mut R,
    writer: &mut W,
    file_label: &str,
    params: &CdcParams,
) -> Result<Vec<Chunk>> {
    params.validate()?;
    let total_size = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    let header = IdxHeader {
        format: FORMAT,
        params: params.clone(),
        file: file_label.to_string(),
        size: total_size,
        sha256: ZERO_SHA.to_string(),
    };
    let header_line = serde_json::to_string(&header)?;
    if header_line.len() > 64 * 1024 {
        bail!("index header too large");
    }
    writeln!(writer, "{}", header_line)?;

    let mut chunks = Vec::new();
    let mut whole = Sha256::new();
    for_each_chunk(reader, params, |data, offset, sha| {
        whole.update(data);
        writeln!(writer, "{} {} {}", offset, data.len(), sha)?;
        chunks.push(Chunk {
            offset,
            length: data.len() as u64,
            sha256: sha.to_string(),
        });
        Ok(())
    })?;
    let file_sha = hex_encode(&whole.finalize());
    let done = IdxHeader {
        sha256: file_sha,
        ..header
    };
    let done_line = serde_json::to_string(&done)?;
    if done_line.len() != header_line.len() {
        bail!("index header length changed");
    }
    writer.seek(SeekFrom::Start(0))?;
    writeln!(writer, "{}", done_line)?;
    writer.flush()?;
    Ok(chunks)
}

/// 流式读取 `.idx`；超过 INDEX_MAX_BYTES 直接拒绝（调用方可回退全量）。
pub fn read_index<R: BufRead>(reader: R) -> Result<(IdxHeader, Vec<Chunk>)> {
    let mut lines = reader.lines();
    let header_line = lines.next().context("empty index")??;
    let header: IdxHeader = serde_json::from_str(&header_line).context("parse index header")?;
    if header.format != FORMAT {
        bail!("unsupported index format: {}", header.format);
    }
    header.params.validate()?;
    let mut chunks = Vec::new();
    let mut bytes = header_line.len() as u64 + 1;
    for line in lines {
        let line = line?;
        bytes += line.len() as u64 + 1;
        if bytes > INDEX_MAX_BYTES {
            bail!("index exceeds {} bytes", INDEX_MAX_BYTES);
        }
        let mut it = line.split_whitespace();
        let offset: u64 = it.next().context("missing offset")?.parse()?;
        let length: u64 = it.next().context("missing length")?.parse()?;
        let sha256 = it.next().context("missing sha256")?.to_string();
        if hex_decode(&sha256).is_err() || length == 0 || length > MAX_SIZE {
            bail!("invalid index line: {}", line);
        }
        chunks.push(Chunk {
            offset,
            length,
            sha256,
        });
    }
    Ok((header, chunks))
}

pub fn read_index_file(path: &std::path::Path) -> Result<(IdxHeader, Vec<Chunk>)> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > INDEX_MAX_BYTES {
        bail!("index file too large: {} bytes", meta.len());
    }
    let f = std::fs::File::open(path)?;
    read_index(BufReader::new(f))
}

pub fn chunk_store_path(store: &std::path::Path, sha256: &str) -> std::path::PathBuf {
    store.join(&sha256[0..2]).join(sha256)
}

/// 按 `.idx` 把源设备切成块写入去重块仓库（已存在则跳过）。
pub fn pack_chunks<R: Read>(
    reader: &mut R,
    chunks: &[Chunk],
    store: &std::path::Path,
) -> Result<u64> {
    params_check_aligned(chunks)?;
    let mut pos = 0u64;
    let mut stored = 0u64;
    for c in chunks {
        if c.offset != pos {
            bail!("index offset gap: expected {}, got {}", pos, c.offset);
        }
        let mut data = vec![0u8; c.length as usize];
        reader.read_exact(&mut data)?;
        if sha256_hex(&data) != c.sha256 {
            bail!("chunk at {} sha256 mismatch", c.offset);
        }
        let dst = chunk_store_path(store, &c.sha256);
        if !dst.is_file() {
            std::fs::create_dir_all(dst.parent().context("no parent")?)?;
            let tmp = dst.with_extension("tmp");
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&data)?;
            f.flush()?;
            std::fs::rename(&tmp, &dst)?;
            stored += 1;
        }
        pos += c.length;
    }
    Ok(stored)
}

fn params_check_aligned(chunks: &[Chunk]) -> Result<()> {
    for c in chunks {
        if c.offset % ALIGN != 0 || c.length % ALIGN != 0 {
            bail!("chunk not {} byte aligned: offset={} length={}", ALIGN, c.offset, c.length);
        }
    }
    Ok(())
}

/// 计算一台目标机相对目标镜像的缺失块（按 sha256 比对，与偏移无关）。
pub fn missing_chunks<'a>(target: &'a [Chunk], local_hashes: &HashSet<String>) -> Vec<&'a Chunk> {
    target
        .iter()
        .filter(|c| !local_hashes.contains(&c.sha256))
        .collect()
}

/// 把若干目标机的缺失块求并集（按 sha256 去重），并按 `partition_index` + `offset` 排序。
/// 相邻的缺失块会被标记为同一连续区段（extent），客户端顺序写盘，等效于 FOG 的
/// 「相邻缺失块 Range 合并」，同时保留单块 sha256 精度以便各机选择性应用。
pub fn plan_union<'a>(
    partitions: &HashMap<u32, &'a [Chunk]>,
    local_indexes: &[HashMap<u32, HashSet<String>>],
) -> (Vec<(u32, &'a Chunk)>, u64) {
    // 以 (partition, offset) 为键：同一内容块可能出现在多个偏移，必须分别补齐
    let mut chosen: HashMap<(u32, u64), (u32, &'a Chunk)> = HashMap::new();
    for local in local_indexes {
        for (&pidx, chunks) in partitions {
            let have = local.get(&pidx);
            for c in *chunks {
                if !have.is_some_and(|s| s.contains(&c.sha256)) {
                    chosen.entry((pidx, c.offset)).or_insert((pidx, c));
                }
            }
        }
    }
    let mut items: Vec<(u32, &'a Chunk)> = chosen.into_values().collect();
    items.sort_by_key(|(pidx, c)| (*pidx, c.offset));
    let mut extents = 0u64;
    let mut prev: Option<(u32, u64)> = None;
    for (pidx, c) in &items {
        match prev {
            Some((pp, end)) if pp == *pidx && end == c.offset => {}
            _ => extents += 1,
        }
        prev = Some((*pidx, c.offset + c.length));
    }
    (items, extents)
}

pub fn write_delta_header<W: Write>(writer: &mut W, header: &DeltaHeader) -> Result<()> {
    writer.write_all(DELTA_MAGIC)?;
    writer.write_all(&header.version.to_be_bytes())?;
    let body = serde_json::to_vec(header)?;
    writer.write_all(&(body.len() as u32).to_be_bytes())?;
    writer.write_all(&body)?;
    Ok(())
}

pub fn read_delta_header<R: Read>(reader: &mut R) -> Result<DeltaHeader> {
    let mut magic = [0u8; 10];
    reader.read_exact(&mut magic)?;
    if &magic != DELTA_MAGIC {
        bail!("bad delta magic");
    }
    let mut ver = [0u8; 4];
    reader.read_exact(&mut ver)?;
    let version = u32::from_be_bytes(ver);
    if version != DELTA_VERSION {
        bail!("unsupported delta version: {}", version);
    }
    let mut len = [0u8; 4];
    reader.read_exact(&mut len)?;
    let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
    reader.read_exact(&mut body)?;
    let header: DeltaHeader = serde_json::from_slice(&body)?;
    header.params.validate()?;
    Ok(header)
}

pub fn write_delta_record<W: Write>(writer: &mut W, rec: &DeltaRecord) -> Result<()> {
    writer.write_all(&rec.partition_index.to_be_bytes())?;
    writer.write_all(&rec.offset.to_be_bytes())?;
    writer.write_all(&rec.length.to_be_bytes())?;
    writer.write_all(&hex_decode(&rec.sha256)?)?;
    writer.write_all(&rec.data)?;
    Ok(())
}

pub fn read_delta_record<R: Read>(reader: &mut R) -> Result<DeltaRecord> {
    let mut p = [0u8; 4];
    reader.read_exact(&mut p)?;
    let partition_index = u32::from_be_bytes(p);
    let mut o = [0u8; 8];
    reader.read_exact(&mut o)?;
    let offset = u64::from_be_bytes(o);
    let mut l = [0u8; 4];
    reader.read_exact(&mut l)?;
    let length = u32::from_be_bytes(l);
    if length == 0 || length as u64 > MAX_SIZE {
        bail!("invalid delta record length: {}", length);
    }
    let mut sha = [0u8; 32];
    reader.read_exact(&mut sha)?;
    let mut data = vec![0u8; length as usize];
    reader.read_exact(&mut data)?;
    Ok(DeltaRecord {
        partition_index,
        offset,
        length,
        sha256: hex_encode(&sha),
        data,
    })
}

/// 生成 delta 包：只写入并集差异块，每块从去重块仓库读取并校验 sha256。
pub fn write_delta_package<W: Write>(
    writer: &mut W,
    header: &DeltaHeader,
    items: &[(u32, &Chunk)],
    store: &std::path::Path,
) -> Result<()> {
    write_delta_header(writer, header)?;
    for (pidx, c) in items {
        let path = chunk_store_path(store, &c.sha256);
        let mut data = vec![0u8; c.length as usize];
        let mut f = std::fs::File::open(&path)
            .with_context(|| format!("missing chunk {}", path.display()))?;
        f.read_exact(&mut data)?;
        if sha256_hex(&data) != c.sha256 {
            bail!("chunk {} corrupted in store", c.sha256);
        }
        write_delta_record(
            writer,
            &DeltaRecord {
                partition_index: *pidx,
                offset: c.offset,
                length: c.length as u32,
                sha256: c.sha256.clone(),
                data,
            },
        )?;
    }
    writer.flush()?;
    Ok(())
}

/// 客户端应用 delta 包：逐块校验 sha256，仅把本地 idx 中不存在的块写入目标设备。
/// `devices` 以分区号索引；返回 (应用块数, 跳过块数, 写入字节数)。
pub fn apply_delta_package<R: Read>(
    reader: &mut R,
    local: &HashMap<u32, HashSet<String>>,
    devices: &HashMap<u32, std::fs::File>,
) -> Result<(u64, u64, u64)> {
    let header = read_delta_header(reader)?;
    let mut applied = 0u64;
    let mut skipped = 0u64;
    let mut bytes = 0u64;
    for _ in 0..header.missing_chunks {
        let rec = read_delta_record(reader)?;
        let actual = sha256_hex(&rec.data);
        if actual != rec.sha256 {
            bail!(
                "delta chunk sha256 mismatch at p{} offset {}: {} != {}",
                rec.partition_index,
                rec.offset,
                actual,
                rec.sha256
            );
        }
        let have = local
            .get(&rec.partition_index)
            .is_some_and(|s| s.contains(&rec.sha256));
        if have {
            skipped += 1;
            continue;
        }
        let dev = devices
            .get(&rec.partition_index)
            .context("missing target device for delta record")?;
        // 通过 &File 的 try_clone 获得独立句柄再做 seek+write，避免影响外部游标
        let mut handle = dev.try_clone()?;
        handle.seek(SeekFrom::Start(rec.offset))?;
        handle.write_all(&rec.data)?;
        applied += 1;
        bytes += rec.data.len() as u64;
    }
    for dev in devices.values() {
        dev.sync_all()?;
    }
    Ok((applied, skipped, bytes))
}

pub fn local_hashes_by_partition(
    indexes: &HashMap<u32, Vec<Chunk>>,
) -> HashMap<u32, HashSet<String>> {
    indexes
        .iter()
        .map(|(&k, v)| (k, v.iter().map(|c| c.sha256.clone()).collect()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| ((i * 31 + seed as usize) % 251) as u8).collect()
    }

    #[test]
    fn gear_table_is_stable() {
        let t = gear_table();
        assert_eq!(t.len(), 256);
        assert_ne!(t[0], t[1]);
        let mut h = Sha256::new();
        h.update(SEED);
        h.update(0u32.to_be_bytes());
        let d = h.finalize();
        assert_eq!(t[0], u32::from_be_bytes([d[0], d[1], d[2], d[3]]));
    }

    #[test]
    fn cdc_boundaries_are_aligned_and_bounded() {
        let data = pattern(12 * 1024 * 1024, 7);
        let mut chunks = Vec::new();
        for_each_chunk(&mut Cursor::new(&data), &CdcParams::default(), |buf, off, sha| {
            assert_eq!(sha, sha256_hex(buf));
            assert_eq!(off % ALIGN, 0);
            assert!(buf.len() >= MIN_SIZE as usize || off + buf.len() as u64 == data.len() as u64);
            assert!(buf.len() <= MAX_SIZE as usize);
            chunks.push((off, buf.len(), sha.to_string()));
            Ok(())
        })
        .unwrap();
        let total: u64 = chunks.iter().map(|c| c.1 as u64).sum();
        assert_eq!(total, data.len() as u64);
        assert_eq!(chunks.first().unwrap().0, 0);
        assert!(chunks.len() >= 3);
    }

    #[test]
    fn cdc_resyncs_after_local_edit() {
        let base = pattern(24 * 1024 * 1024, 3);
        let mut edited = base.clone();
        // 覆盖 2MiB 处 4KiB：模拟文件系统写入固定块（分区不会整体平移）
        edited[2 * 1024 * 1024..2 * 1024 * 1024 + 4096].copy_from_slice(&pattern(4096, 99));
        let collect = |data: &Vec<u8>| {
            let mut out = Vec::new();
            for_each_chunk(&mut Cursor::new(data), &CdcParams::default(), |_, _, sha| {
                out.push(sha.to_string());
                Ok(())
            })
            .unwrap();
            out
        };
        let a = collect(&base);
        let b = collect(&edited);
        let set_a: HashSet<String> = a.iter().cloned().collect();
        let missing = b.iter().filter(|s| !set_a.contains(*s)).count();
        // 固定 4MiB 对齐时插入会导致后续全部错位；CDC 应只影响少数块
        assert!(missing < b.len() / 2, "missing={} total={}", missing, b.len());
    }

    #[test]
    fn union_covers_chunks_missing_on_any_host() {
        let chunks = vec![
            Chunk { offset: 0, length: 1024, sha256: "a".repeat(64) },
            Chunk { offset: 1024, length: 1024, sha256: "b".repeat(64) },
            Chunk { offset: 2048, length: 1024, sha256: "c".repeat(64) },
        ];
        let mut partitions = HashMap::new();
        partitions.insert(2u32, chunks.as_slice());
        let host1 = HashMap::from([(2u32, HashSet::from(["a".repeat(64)]))]);
        let host2 = HashMap::from([(2u32, HashSet::from(["b".repeat(64)]))]);
        let (items, extents) = plan_union(&partitions, &[host1, host2]);
        assert_eq!(items.len(), 3);
        assert_eq!(extents, 1);
        assert_eq!(items[0].1.sha256, "a".repeat(64));
        assert_eq!(items[1].1.sha256, "b".repeat(64));
        assert_eq!(items[2].1.sha256, "c".repeat(64));
    }

    #[test]
    fn index_roundtrip_and_delta_apply() {
        let data = pattern(6 * 1024 * 1024, 11);
        let mut source = Cursor::new(data.clone());
        let mut idx_bytes = Cursor::new(Vec::new());
        let chunks = build_index(
            &mut source,
            &mut idx_bytes,
            "root.img",
            &CdcParams::default(),
        )
        .unwrap();
        let (header, read_chunks) = read_index(Cursor::new(idx_bytes.into_inner())).unwrap();
        assert_eq!(header.sha256, sha256_hex(&data));
        assert_eq!(read_chunks, chunks);

        let store = std::env::temp_dir().join(format!("clone-cdc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store);
        std::fs::create_dir_all(&store).unwrap();
        pack_chunks(&mut Cursor::new(&data), &chunks, &store).unwrap();

        // 本地已有除最后一块外的所有块
        let mut local_data = data.clone();
        let last = chunks.last().unwrap();
        let zero = vec![0u8; last.length as usize];
        local_data[last.offset as usize..(last.offset + last.length) as usize].copy_from_slice(&zero);
        let mut local_idx = Cursor::new(Vec::new());
        build_index(
            &mut Cursor::new(&local_data),
            &mut local_idx,
            "local",
            &CdcParams::default(),
        )
        .unwrap();
        let (_, local_chunks) = read_index(Cursor::new(local_idx.into_inner())).unwrap();

        let mut partitions = HashMap::new();
        partitions.insert(2u32, chunks.as_slice());
        let mut local = HashMap::new();
        local.insert(
            2u32,
            local_chunks.iter().map(|c| c.sha256.clone()).collect::<HashSet<_>>(),
        );
        let (items, extents) = plan_union(&partitions, &[local.clone()]);
        assert!(!items.is_empty());
        assert_eq!(extents, 1);
        let hdr = DeltaHeader {
            format: FORMAT,
            version: DELTA_VERSION,
            target_version: "linux-v2".into(),
            params: CdcParams::default(),
            total_chunks: chunks.len() as u64,
            missing_chunks: items.len() as u64,
            extents,
        };
        let mut pkg = Cursor::new(Vec::new());
        write_delta_package(&mut pkg, &hdr, &items, &store).unwrap();
        let mut target_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(store.join("target.img"))
            .unwrap();
        target_file.write_all(&local_data).unwrap();
        let mut devices = HashMap::new();
        devices.insert(2u32, target_file.try_clone().unwrap());
        let (applied, skipped, _) =
            apply_delta_package(&mut Cursor::new(pkg.into_inner()), &local, &devices).unwrap();
        assert_eq!(applied, items.len() as u64);
        assert_eq!(skipped, 0);
        let mut result = Vec::new();
        target_file.seek(SeekFrom::Start(0)).unwrap();
        target_file.read_to_end(&mut result).unwrap();
        assert_eq!(result, data);
        let _ = std::fs::remove_dir_all(&store);
    }
}
