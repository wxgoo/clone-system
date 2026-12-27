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
    pub disk: String,
    pub alignment: String,
    pub partitions: Vec<crate::config::PartitionSpec>,
    pub files: Vec<ManifestFile>,
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}
