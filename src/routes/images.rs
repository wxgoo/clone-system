use crate::models::{now_iso, Image};
use crate::routes::err;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::path::{Path as FsPath, PathBuf};
use tokio::io::AsyncWriteExt;

#[derive(Debug, Deserialize)]
pub struct CreateImageReq {
    pub name: String,
    pub version: String,
    pub os: Option<String>,
    /// 可省略：默认 <images_dir>/<name>-<version>
    pub path: Option<String>,
    pub parent_version: Option<String>,
    pub group: Option<String>,
}

fn manifest_value(manifest_json: &Option<String>, key: &str) -> Option<String> {
    let m = manifest_json.as_ref()?;
    let v: serde_json::Value = serde_json::from_str(m).ok()?;
    v.get(key).and_then(|x| x.as_str()).map(|s| s.to_string())
}

fn infer_group(
    req_group: Option<String>,
    manifest_group: Option<String>,
    name: &str,
    groups: &[crate::config::GroupConfig],
    pool_group_names: &[String],
) -> String {
    for cand in [req_group, manifest_group] {
        if let Some(g) = cand {
            let g = g.trim().to_lowercase();
            if !g.is_empty() {
                return g;
            }
        }
    }
    let n = name.to_lowercase();
    for g in groups.iter().map(|g| g.name.to_lowercase()).chain(pool_group_names.iter().cloned()) {
        if n.starts_with(&format!("{}-", g)) || n == g {
            return g;
        }
    }
    "default".to_string()
}

pub async fn list_images(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query_as::<_, Image>("SELECT * FROM images ORDER BY id DESC")
        .fetch_all(&state.pool)
        .await
    {
        Ok(rows) => Json(json!(rows)).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn create_image(
    State(state): State<AppState>,
    Json(req): Json<CreateImageReq>,
) -> impl IntoResponse {
    if req.name.trim().is_empty() || req.version.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "name and version are required").into_response();
    }
    let path = req.path.unwrap_or_else(|| {
        format!(
            "{}/{}-{}",
            state.config.paths.images_dir.trim_end_matches('/'),
            req.name.trim(),
            req.version.trim()
        )
    });
    if !FsPath::new(&path).is_dir() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("image directory does not exist: {}", path),
        )
        .into_response();
    }

    let parent_id = match &req.parent_version {
        Some(pv) => {
            let row = sqlx::query("SELECT id FROM images WHERE version = ?")
                .bind(pv)
                .fetch_optional(&state.pool)
                .await;
            match row {
                Ok(Some(r)) => Some(r.get::<i64, _>("id")),
                Ok(None) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        format!("parent_version {} not found", pv),
                    )
                    .into_response()
                }
                Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
            }
        }
        None => None,
    };

    let manifest_json = std::fs::read_to_string(FsPath::new(&path).join("manifest.json")).ok();
    let sha256 = manifest_value(&manifest_json, "sha256");
    let os = req.os
        .or_else(|| manifest_value(&manifest_json, "os"))
        .unwrap_or_else(|| state.config.partition_template.os.clone());
    let db_groups: Vec<String> = sqlx::query_scalar("SELECT name FROM groups")
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();
    let group = infer_group(
        req.group,
        manifest_value(&manifest_json, "group"),
        &req.name,
        &state.config.groups,
        &db_groups,
    );
    let ts = now_iso();
    let res = sqlx::query(
        r#"INSERT INTO images(name, version, parent_id, base_image_id, os, path,
                              manifest_json, sha256, created_at, group_name)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT(name, version) DO UPDATE SET
             os = excluded.os, path = excluded.path,
             manifest_json = excluded.manifest_json, sha256 = excluded.sha256,
             group_name = excluded.group_name"#,
    )
    .bind(&req.name)
    .bind(&req.version)
    .bind(parent_id)
    .bind(parent_id)
    .bind(&os)
    .bind(&path)
    .bind(&manifest_json)
    .bind(&sha256)
    .bind(&ts)
    .bind(&group)
    .execute(&state.pool)
    .await;

    match res {
        Ok(_) => {
            let id: i64 = sqlx::query_scalar("SELECT id FROM images WHERE name = ? AND version = ?")
                .bind(&req.name)
                .bind(&req.version)
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
            Json(json!({"ok": true, "id": id, "group": group})).into_response()
        }
        Err(e) => err(StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

/// 自动发现 images_dir 下所有含 manifest.json 的镜像目录并登记/更新（幂等）。
/// make-image.sh 制作完成后无需手工填写绝对路径。
pub async fn scan_images(State(state): State<AppState>) -> impl IntoResponse {
    let root = FsPath::new(&state.config.paths.images_dir);
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) => {
            return err(
                StatusCode::BAD_REQUEST,
                format!("无法读取镜像目录 {}: {}", root.display(), e),
            )
            .into_response()
        }
    };
    let db_groups: Vec<String> = sqlx::query_scalar("SELECT name FROM groups")
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();
    let mut found = 0usize;
    let mut added = 0usize;
    let ts = now_iso();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("manifest.json");
        if !manifest_path.is_file() {
            continue;
        }
        found += 1;
        let Ok(text) = std::fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let dirname = entry.file_name().to_string_lossy().to_string();
        let name = val
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                dirname.rsplit_once('-').map(|(n, _)| n.to_string()).unwrap_or(dirname.clone())
            });
        let version = val
            .get("version")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                dirname
                    .rsplit_once('-')
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_else(|| "v1".to_string())
            });
        let os = val
            .get("os")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| state.config.partition_template.os.clone());
        let sha256 = val.get("sha256").and_then(|v| v.as_str()).map(|s| s.to_string());
        let group = infer_group(
            None,
            val.get("group").and_then(|v| v.as_str()).map(|s| s.to_string()),
            &name,
            &state.config.groups,
            &db_groups,
        );
        let existing: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM images WHERE name = ? AND version = ?")
                .bind(&name)
                .bind(&version)
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
        if existing == 0 {
            added += 1;
        }
        let _ = sqlx::query(
            r#"INSERT INTO images(name, version, os, path, manifest_json, sha256, created_at, group_name)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT(name, version) DO UPDATE SET
                 os=excluded.os, path=excluded.path, manifest_json=excluded.manifest_json,
                 sha256=excluded.sha256, group_name=excluded.group_name"#,
        )
        .bind(&name)
        .bind(&version)
        .bind(&os)
        .bind(dir.to_string_lossy().to_string())
        .bind(&text)
        .bind(&sha256)
        .bind(&ts)
        .bind(&group)
        .execute(&state.pool)
        .await;
    }
    Json(json!({"ok": true, "scanned": found, "added": added})).into_response()
}

pub async fn diff_image(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let image = sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await;
    let image = match image {
        Ok(Some(i)) => i,
        Ok(None) => return err(StatusCode::NOT_FOUND, "image not found").into_response(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let cdc = match crate::routes::delta::load_cdc_manifest(&image) {
        Ok(c) => c,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let store = FsPath::new(&image.path).join(&cdc.chunk_dir);
    let mut parts = Vec::new();
    for (&pidx, rel) in &cdc.indexes {
        let p = FsPath::new(&image.path).join(rel);
        match crate::cdc::read_index_file(&p) {
            Ok((header, chunks)) => parts.push(json!({
                "partition": pidx,
                "size": header.size,
                "sha256": header.sha256,
                "chunks": chunks.len()
            })),
            Err(e) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("read CDC index {}: {}", p.display(), e),
                )
                .into_response()
            }
        }
    }
    Json(json!({
        "ok": true,
        "image_id": id,
        "format": cdc.format,
        "params": cdc.params,
        "chunk_dir": store.to_string_lossy().replace('\\', "/"),
        "chunk_store_ready": store.is_dir(),
        "partitions": parts
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    pub name: Option<String>,
    pub version: Option<String>,
    pub os: Option<String>,
    pub group: Option<String>,
}

fn safe_segment(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 64
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn validate_tar(tar: &FsPath) -> anyhow::Result<()> {
    let out = std::process::Command::new("tar")
        .arg("-tf")
        .arg(tar)
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "tar 校验失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let p = line.trim_end_matches('/');
        if p.starts_with('/') || p.split('/').any(|seg| seg == "..") {
            anyhow::bail!("tar 包含不安全路径: {}", line);
        }
    }
    Ok(())
}

fn unpack_tar(tar: &FsPath, stage: &FsPath) -> anyhow::Result<()> {
    validate_tar(tar)?;
    if stage.exists() {
        std::fs::remove_dir_all(stage)?;
    }
    std::fs::create_dir_all(stage)?;
    let out = std::process::Command::new("tar")
        .arg("-xf")
        .arg(tar)
        .arg("-C")
        .arg(stage)
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "tar 解包失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if !stage.join("manifest.json").is_file() {
        anyhow::bail!("镜像包缺少 manifest.json");
    }
    Ok(())
}

/// 接收母机本地制作端流式上传的镜像 tar 包：
///   tar -C "$OUT_DIR" -cf - . | curl -X PUT --data-binary @- -H "X-Token: TOKEN" \
///     "http://server:8000/api/images/upload?name=lab-a&version=v2"
/// 解包成功后自动登记到数据库，供一键同传使用。
pub async fn upload_image(
    State(state): State<AppState>,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> impl IntoResponse {
    if let Some(ref n) = q.name {
        if !safe_segment(n) {
            return err(StatusCode::BAD_REQUEST, "invalid image name").into_response();
        }
    }
    if let Some(ref v) = q.version {
        if !safe_segment(v) {
            return err(StatusCode::BAD_REQUEST, "invalid image version").into_response();
        }
    }
    let images_root = PathBuf::from(&state.config.paths.images_dir);
    if let Err(e) = std::fs::create_dir_all(&images_root) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let tmp_tar = images_root.join(format!(".upload-{}.tar", std::process::id()));
    let mut f = match tokio::fs::File::create(&tmp_tar).await {
        Ok(f) => f,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let mut bytes = 0u64;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(data) => {
                bytes += data.len() as u64;
                if let Err(e) = f.write_all(&data).await {
                    let _ = f.shutdown().await;
                    let _ = std::fs::remove_file(&tmp_tar);
                    return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_tar);
                return err(StatusCode::BAD_REQUEST, e.to_string()).into_response();
            }
        }
    }
    if let Err(e) = f.shutdown().await {
        let _ = std::fs::remove_file(&tmp_tar);
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    if bytes == 0 {
        let _ = std::fs::remove_file(&tmp_tar);
        return err(StatusCode::BAD_REQUEST, "empty upload").into_response();
    }

    let tar_path = tmp_tar.clone();
    let q_name = q.name.clone();
    let q_version = q.version.clone();
    let unpack_res = tokio::task::spawn_blocking(move || {
        let probe_name = q_name.unwrap_or_else(|| "upload".to_string());
        let probe_ver = q_version.unwrap_or_else(|| "v1".to_string());
        let stage_dir = images_root.join(format!(".{}-{}.uploading", probe_name, probe_ver));
        unpack_tar(&tar_path, &stage_dir)?;
        let manifest_text = std::fs::read_to_string(stage_dir.join("manifest.json"))?;
        let val: serde_json::Value = serde_json::from_str(&manifest_text)?;
        let name = val
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| safe_segment(s))
            .unwrap_or(&probe_name)
            .to_string();
        let version = val
            .get("version")
            .and_then(|v| v.as_str())
            .filter(|s| safe_segment(s))
            .unwrap_or(&probe_ver)
            .to_string();
        let final_dir = images_root.join(format!("{}-{}", name, version));
        let backup = final_dir.with_extension("upload-old");
        if backup.exists() {
            std::fs::remove_dir_all(&backup)?;
        }
        if final_dir.exists() {
            std::fs::rename(&final_dir, &backup)?;
        }
        if let Err(e) = std::fs::rename(&stage_dir, &final_dir) {
            if backup.exists() {
                let _ = std::fs::rename(&backup, &final_dir);
            }
            return Err(e.into());
        }
        if backup.exists() {
            let _ = std::fs::remove_dir_all(&backup);
        }
        Ok::<(String, String, String, PathBuf), anyhow::Error>((
            name, version, manifest_text, final_dir,
        ))
    })
    .await;
    let _ = std::fs::remove_file(&tmp_tar);
    let (name, version, manifest_text, final_dir) = match unpack_res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let val: serde_json::Value = serde_json::from_str(&manifest_text).unwrap_or_default();
    let os = val
        .get("os")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or(q.os)
        .unwrap_or_else(|| state.config.partition_template.os.clone());
    let sha256 = val.get("sha256").and_then(|v| v.as_str()).map(|s| s.to_string());
    let db_groups: Vec<String> = sqlx::query_scalar("SELECT name FROM groups")
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();
    let group = infer_group(
        q.group.or_else(|| {
            val.get("group")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        }),
        None,
        &name,
        &state.config.groups,
        &db_groups,
    );
    let ts = now_iso();
    let res = sqlx::query(
        r#"INSERT INTO images(name, version, os, path, manifest_json, sha256, created_at, group_name)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT(name, version) DO UPDATE SET
             os=excluded.os, path=excluded.path, manifest_json=excluded.manifest_json,
             sha256=excluded.sha256, group_name=excluded.group_name"#,
    )
    .bind(&name)
    .bind(&version)
    .bind(&os)
    .bind(final_dir.to_string_lossy().to_string())
    .bind(&manifest_text)
    .bind(&sha256)
    .bind(&ts)
    .bind(&group)
    .execute(&state.pool)
    .await;
    match res {
        Ok(_) => {
            let id: i64 = sqlx::query_scalar("SELECT id FROM images WHERE name = ? AND version = ?")
                .bind(&name)
                .bind(&version)
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
            Json(json!({
                "ok": true, "id": id, "name": name, "version": version,
                "group": group, "os": os, "bytes": bytes,
                "path": final_dir.to_string_lossy()
            }))
            .into_response()
        }
        Err(e) => err(StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}
