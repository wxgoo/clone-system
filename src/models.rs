use serde::{Deserialize, Serialize};
use sqlx::Row;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Machine {
    pub mac: String,
    pub ip: Option<String>,
    pub disk: Option<String>,
    pub capacity_bytes: Option<i64>,
    pub uefi: Option<i64>,
    pub status: Option<String>,
    pub current_image_version: Option<String>,
    pub last_seen: Option<String>,
    pub group_name: Option<String>,
    pub model: Option<String>,
    pub subnet: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for Machine {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            mac: row.try_get("mac")?,
            ip: row.try_get("ip")?,
            disk: row.try_get("disk")?,
            capacity_bytes: row.try_get("capacity_bytes")?,
            uefi: row.try_get("uefi")?,
            status: row.try_get("status")?,
            current_image_version: row.try_get("current_image_version")?,
            last_seen: row.try_get("last_seen")?,
            group_name: row.try_get("group_name").ok().flatten(),
            model: row.try_get("model").ok().flatten(),
            subnet: row.try_get("subnet").ok().flatten(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Image {
    pub id: i64,
    pub name: String,
    pub version: String,
    pub os: Option<String>,
    pub path: String,
    pub manifest_json: Option<String>,
    pub sha256: Option<String>,
    pub created_at: Option<String>,
    pub group_name: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for Image {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            version: row.try_get("version")?,
            os: row.try_get("os")?,
            path: row.try_get("path")?,
            manifest_json: row.try_get("manifest_json")?,
            sha256: row.try_get("sha256")?,
            created_at: row.try_get("created_at")?,
            group_name: row.try_get("group_name").ok().flatten(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: i64,
    pub image_id: i64,
    pub mode: String,
    pub status: String,
    pub created_at: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub subnet: Option<String>,
    pub transport: Option<String>,
    pub port_shift: Option<i64>,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for Task {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            image_id: row.try_get("image_id")?,
            mode: row.try_get("mode")?,
            status: row.try_get("status")?,
            created_at: row.try_get("created_at")?,
            started_at: row.try_get("started_at")?,
            finished_at: row.try_get("finished_at")?,
            subnet: row.try_get("subnet").ok().flatten(),
            transport: row.try_get("transport").ok().flatten(),
            port_shift: row.try_get("port_shift").ok().flatten(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTarget {
    pub task_id: i64,
    pub mac: String,
    pub status: String,
    pub mode: Option<String>,
    pub stage: Option<String>,
    pub progress: i64,
    pub error: Option<String>,
    pub target_version: Option<String>,
    pub updated_at: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for TaskTarget {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            task_id: row.try_get("task_id")?,
            mac: row.try_get("mac")?,
            status: row.try_get("status")?,
            mode: row.try_get("mode").ok().flatten(),
            stage: row.try_get("stage")?,
            progress: row.try_get("progress")?,
            error: row.try_get("error")?,
            target_version: row.try_get("target_version")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: i64,
    pub mac: Option<String>,
    pub task_id: Option<i64>,
    pub stage: Option<String>,
    pub message: Option<String>,
    pub ts: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow> for Event {
    fn from_row(row: &'r sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            mac: row.try_get("mac")?,
            task_id: row.try_get("task_id")?,
            stage: row.try_get("stage")?,
            message: row.try_get("message")?,
            ts: row.try_get("ts")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    pub name: String,
    pub sha256: Option<String>,
    pub size: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub os: Option<String>,
    #[serde(default = "default_disk")]
    pub disk: String,
    #[serde(default = "default_alignment")]
    pub alignment: String,
    #[serde(default)]
    pub partitions: Vec<crate::config::PartitionSpec>,
    pub files: Vec<ManifestFile>,
    /// 镜像所属型号组（由 make-image.sh --group 写入）
    #[serde(default)]
    pub group: Option<String>,
    /// 目标盘最小容量（字节）；省略时按固定分区布局推算
    #[serde(default)]
    pub min_disk_bytes: Option<i64>,
}

impl Manifest {
    /// 计算固定分区布局所需的最小磁盘字节数（含 GPT 尾部余量）
    /// "rest" 分区自动吸收剩余空间，因此不计入最小需求，支持同型号不同容量硬盘。
    pub fn min_disk_bytes_required(&self) -> i64 {
        if let Some(v) = self.min_disk_bytes {
            if v > 0 {
                return v;
            }
        }
        let align = 1024 * 1024i64;
        let mut max_end = align;
        for p in &self.partitions {
            let start = parse_size(p.start.as_deref().unwrap_or("")).unwrap_or(0);
            let base = if start > 0 { start } else { max_end };
            if start > 0 {
                max_end = max_end.max(start);
            }
            let s = p.size.trim();
            if s.is_empty() || s == "rest" || s == "0" {
                continue;
            }
            if let Some(sz) = parse_size(s) {
                max_end = max_end.max(base + sz);
            }
        }
        max_end + align
    }
}

/// 解析 sgdisk 风格容量："300M" / "300MiB" / "100G" / "1MiB" / 裸字节
pub fn parse_size(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let idx = match s.find(|c: char| !c.is_ascii_digit() && c != '.') {
        Some(i) => i,
        None => return s.parse::<i64>().ok(),
    };
    let num: f64 = s[..idx].parse().ok()?;
    let unit = s[idx..].trim().to_ascii_lowercase();
    let mult = match unit.as_str() {
        "" | "b" | "byte" | "bytes" => 1f64,
        "k" | "kb" | "kib" => 1024f64,
        "m" | "mb" | "mib" => 1024f64 * 1024f64,
        "g" | "gb" | "gib" => 1024f64 * 1024f64 * 1024f64,
        "t" | "tb" | "tib" => 1024f64 * 1024f64 * 1024f64 * 1024f64,
        _ => return None,
    };
    Some((num * mult).round() as i64)
}

fn default_disk() -> String {
    "/dev/sda".into()
}

fn default_alignment() -> String {
    "1MiB".into()
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_units() {
        let m = 1024 * 1024;
        assert_eq!(parse_size("300M"), Some(300 * m));
        assert_eq!(parse_size("300MiB"), Some(300 * m));
        assert_eq!(parse_size("100G"), Some(100 * 1024 * m));
        assert_eq!(parse_size("1MiB"), Some(m));
        assert_eq!(parse_size("1048576"), Some(m));
        assert_eq!(parse_size("rest"), None);
    }

    #[test]
    fn min_disk_ignores_rest_partition() {
        let m = 1024 * 1024i64;
        let manifest = Manifest {
            os: Some("windows".into()),
            disk: "/dev/sda".into(),
            alignment: "1MiB".into(),
            group: None,
            min_disk_bytes: None,
            files: vec![],
            partitions: vec![
                crate::config::PartitionSpec {
                    index: 1, part_type: "EF00".into(), start: Some("1MiB".into()),
                    size: "300M".into(), fs: "vfat".into(), label: "EFI".into(),
                    restore: true, image: Some("efi.vfat.img".into()), format: None,
                },
                crate::config::PartitionSpec {
                    index: 2, part_type: "0C01".into(), start: Some("304MiB".into()),
                    size: "16M".into(), fs: "none".into(), label: "MSR".into(),
                    restore: false, image: None, format: Some(false),
                },
                crate::config::PartitionSpec {
                    index: 3, part_type: "0700".into(), start: Some("320MiB".into()),
                    size: "100G".into(), fs: "ntfs".into(), label: "Windows".into(),
                    restore: true, image: Some("win.ntfs.img".into()), format: None,
                },
                crate::config::PartitionSpec {
                    index: 4, part_type: "0700".into(), start: None,
                    size: "rest".into(), fs: "ntfs".into(), label: "Data".into(),
                    restore: false, image: None, format: Some(true),
                },
            ],
        };
        let min = manifest.min_disk_bytes_required();
        assert_eq!(min, 320 * m + 100 * 1024 * m + m);
    }
}
