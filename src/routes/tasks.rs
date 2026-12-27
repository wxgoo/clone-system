use crate::models::{now_iso, Image, Manifest, Task, TaskTarget};
use crate::routes::{build_streams_for_image, err, load_manifest, ok};
use crate::state::AppState;
use crate::udpcast::{self, StreamSpec};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::collections::HashSet;
use std::path::Path as FsPath;

#[derive(Debug, Deserialize)]
pub struct CreateTaskReq {
    pub image_name: String,
    pub image_version: String,
    pub targets: Vec<String>,
    pub mode: Option<String>,
    pub group: Option<String>,
    /// multicast / unicast；默认 multicast
    pub transport: Option<String>,
    /// 可选：手工指定子网标识（省略时按机器注册的 subnet）
    pub subnet: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OneClickReq {
    /// 型号组；省略时使用 default
    pub group: Option<String>,
    /// auto / full / delta；默认 auto
    pub mode: Option<String>,
    /// 指定镜像版本；省略时取该组最新镜像
    pub image_name: Option<String>,
    pub image_version: Option<String>,
    pub min_receivers: Option<usize>,
    /// auto / multicast / unicast；auto 由 vlan.default_transport 决定
    pub transport: Option<String>,
    /// 是否按 VLAN/子网分批；省略时由 vlan.batch_by_subnet 决定
    pub batch_by_subnet: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct RetryReq {
    pub targets: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct StartReq {
    pub min_receivers: Option<usize>,
}

struct Bundle {
    streams: Vec<(StreamSpec, usize)>,
    unicast: bool,
}

fn norm_group(s: Option<&str>) -> String {
    s.unwrap_or("").trim().to_lowercase()
}

fn normalize_transport(req: Option<&str>, cfg: &crate::config::Config) -> String {
    let s = req
        .unwrap_or(&cfg.vlan.default_transport)
        .trim()
        .to_lowercase();
    match s.as_str() {
        "unicast" | "http" => "unicast".into(),
        _ => "multicast".into(),
    }
}

async fn pending_counts(state: &AppState, task_id: i64) -> anyhow::Result<(usize, usize)> {
    let rows = sqlx::query(
        "SELECT COALESCE(mode, 'full') AS mode, COUNT(*) AS n FROM task_targets WHERE task_id = ? AND status = 'pending' GROUP BY mode",
    )
    .bind(task_id)
    .fetch_all(&state.pool)
    .await?;
    let mut delta = 0usize;
    let mut full = 0usize;
    for r in rows {
        let m: String = r.get("mode");
        let n: i64 = r.get("n");
        if m == "delta" {
            delta = n as usize;
        } else {
            full += n as usize;
        }
    }
    Ok((delta, full))
}

async fn load_bundle(
    state: &AppState,
    task_id: i64,
    min_receivers: Option<usize>,
) -> anyhow::Result<Bundle> {
    let task = sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| anyhow::anyhow!("task {} not found", task_id))?;
    let image = sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = ?")
        .bind(task.image_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| anyhow::anyhow!("image {} not found", task.image_id))?;
    let (delta_count, full_count) = pending_counts(state, task_id).await?;
    let floor = min_receivers.unwrap_or(0);
    let shift = task.port_shift.unwrap_or(0).max(0) as u16;
    let unicast = task
        .transport
        .as_deref()
        .unwrap_or("multicast")
        .eq_ignore_ascii_case("unicast");
    if unicast {
        // HTTP 单播由客户端按 /api/task 返回的 url 自行下载，无需 udp-sender
        return Ok(Bundle {
            streams: Vec::new(),
            unicast: true,
        });
    }
    let mut streams = Vec::new();

    if delta_count > 0 {
        let pkg = crate::routes::delta::delta_package_path(state, task_id);
        if !pkg.is_file() {
            anyhow::bail!("delta package not ready; wait for all clients to submit .idx");
        }
        streams.push((
            StreamSpec {
                name: format!("task-{}.delta", task_id),
                file: pkg.to_string_lossy().to_string(),
                portbase: state.config.delta.delta_portbase.saturating_add(shift),
            },
            delta_count.max(floor),
        ));
    }
    if full_count > 0 {
        let manifest = load_manifest(&state.config, &image)?;
        for s in build_streams_for_image(&state.config, &image, &manifest, shift) {
            streams.push((s, full_count.max(floor)));
        }
    }
    if streams.is_empty() {
        anyhow::bail!("no pending targets to send");
    }
    Ok(Bundle {
        streams,
        unicast: false,
    })
}

fn validate_manifest_files(image: &Image, manifest: &Manifest) -> Result<(), String> {
    if manifest.files.is_empty() {
        return Err("image directory has no .img files or manifest.json".into());
    }
    for f in &manifest.files {
        let p = FsPath::new(&image.path).join(&f.name);
        if !p.is_file() {
            return Err(format!("image file missing: {}", p.display()));
        }
    }
    Ok(())
}

fn validate_cdc_store(image: &Image) -> Result<(), String> {
    let cdc = crate::routes::delta::load_cdc_manifest(image).map_err(|e| e.to_string())?;
    let store = FsPath::new(&image.path).join(&cdc.chunk_dir);
    if !store.is_dir() {
        return Err("CDC 块仓库缺失：请先在母机用 make-image.sh 生成 cdc 索引与 chunks".into());
    }
    for rel in cdc.indexes.values() {
        if !FsPath::new(&image.path).join(rel).is_file() {
            return Err(format!("CDC 索引缺失: {}", rel));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn create_task_inner(
    state: &AppState,
    image: &Image,
    mode: &str,
    targets: &[String],
    subnet: Option<&str>,
    transport: &str,
    port_shift: u16,
) -> Result<i64, String> {
    let manifest = load_manifest(&state.config, image).map_err(|e| e.to_string())?;
    validate_manifest_files(image, &manifest)?;
    if mode == "delta" {
        validate_cdc_store(image)?;
    }
    let ts = now_iso();
    let status = if transport == "unicast" { "running" } else { "created" };
    let started_at = if transport == "unicast" { Some(&ts) } else { None };
    let insert = sqlx::query(
        r#"INSERT INTO tasks(image_id, mode, status, created_at, started_at, subnet, transport, port_shift)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?)"#,
    )
    .bind(image.id)
    .bind(mode)
    .bind(status)
    .bind(&ts)
    .bind(started_at)
    .bind(subnet)
    .bind(transport)
    .bind(port_shift as i64)
    .execute(&state.pool)
    .await
    .map_err(|e| e.to_string())?;
    let task_id = insert.last_insert_rowid();

    let mut seen = HashSet::new();
    for mac in targets {
        let mac = mac.trim().to_lowercase();
        if mac.is_empty() || !seen.insert(mac.clone()) {
            continue;
        }
        let _ = sqlx::query(
            r#"INSERT OR IGNORE INTO machines(mac, status, last_seen) VALUES (?, 'idle', ?)"#,
        )
        .bind(&mac)
        .bind(&ts)
        .execute(&state.pool)
        .await;
        sqlx::query(
            r#"INSERT INTO task_targets(task_id, mac, status, mode, progress, updated_at)
               VALUES (?, ?, 'pending', ?, 0, ?)"#,
        )
        .bind(task_id)
        .bind(&mac)
        .bind(mode)
        .bind(&ts)
        .execute(&state.pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(task_id)
}

/// 型号隔离校验：禁止把 A 型号镜像下发给 B 型号机器
async fn check_group_compat(
    state: &AppState,
    image: &Image,
    targets: &[String],
) -> Result<(), String> {
    let img_group = norm_group(image.group_name.as_deref());
    if img_group.is_empty() || img_group == "default" {
        // 默认组镜像允许向下兼容未分组的旧机器
        return Ok(());
    }
    let mut conflicts = Vec::new();
    for mac in targets {
        let mac = mac.trim().to_lowercase();
        let row = sqlx::query("SELECT group_name FROM machines WHERE mac = ?")
            .bind(&mac)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
        let mgroup = row
            .and_then(|r| r.get::<Option<String>, _>("group_name"))
            .map(|g| norm_group(Some(&g)))
            .unwrap_or_default();
        if !mgroup.is_empty() && mgroup != "default" && mgroup != img_group {
            conflicts.push(format!("{}({})", mac, mgroup));
        }
    }
    if !conflicts.is_empty() {
        return Err(format!(
            "型号组不匹配：镜像属于 [{}]，但以下机器属于其他组，已阻止混发：{}",
            img_group,
            conflicts.join(", ")
        ));
    }
    Ok(())
}

fn spawn_delta_auto_start(state: AppState, task_id: i64) {
    tokio::spawn(async move {
        for _ in 0..450 {
            if let Ok(bundle) = load_bundle(&state, task_id, None).await {
                let receivers = bundle.streams.iter().map(|(_, n)| *n).max().unwrap_or(0);
                if udpcast::start_task(&state, task_id, bundle.streams)
                    .await
                    .is_ok()
                {
                    let ts = now_iso();
                    let _ = sqlx::query(
                        "UPDATE tasks SET status = 'running', started_at = COALESCE(started_at, ?) WHERE id = ?",
                    )
                    .bind(&ts)
                    .bind(task_id)
                    .execute(&state.pool)
                    .await;
                    tracing::info!(
                        "one-click delta auto started task={} receivers={}",
                        task_id,
                        receivers
                    );
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        tracing::warn!("one-click delta auto start timed out for task={}", task_id);
    });
}

pub async fn list_tasks(State(state): State<AppState>) -> impl IntoResponse {
    let rows = sqlx::query(
        r#"SELECT t.*, i.name AS image_name, i.version AS image_version,
                  i.group_name AS group_name
           FROM tasks t LEFT JOIN images i ON i.id = t.image_id
           ORDER BY t.id DESC LIMIT 200"#,
    )
    .fetch_all(&state.pool)
    .await;

    match rows {
        Ok(rows) => {
            let items: Vec<serde_json::Value> = rows
                .iter()
                .map(|r| {
                    json!({
                        "id": r.get::<i64, _>("id"),
                        "image_id": r.get::<i64, _>("image_id"),
                        "image_name": r.get::<Option<String>, _>("image_name"),
                        "image_version": r.get::<Option<String>, _>("image_version"),
                        "group_name": r.get::<Option<String>, _>("group_name"),
                        "subnet": r.get::<Option<String>, _>("subnet"),
                        "transport": r.get::<Option<String>, _>("transport"),
                        "port_shift": r.get::<Option<i64>, _>("port_shift"),
                        "mode": r.get::<String, _>("mode"),
                        "status": r.get::<String, _>("status"),
                        "created_at": r.get::<Option<String>, _>("created_at"),
                        "started_at": r.get::<Option<String>, _>("started_at"),
                        "finished_at": r.get::<Option<String>, _>("finished_at")
                    })
                })
                .collect();
            Json(json!(items)).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn create_task(
    State(state): State<AppState>,
    Json(req): Json<CreateTaskReq>,
) -> impl IntoResponse {
    let mode = req.mode.unwrap_or_else(|| "full".to_string());
    if mode != "full" && mode != "delta" {
        return err(StatusCode::BAD_REQUEST, "mode must be full or delta").into_response();
    }
    if mode == "delta" && !state.config.delta.enabled {
        return err(StatusCode::BAD_REQUEST, "delta 模式未启用（config.yaml delta.enabled）")
            .into_response();
    }
    if req.targets.is_empty() {
        return err(StatusCode::BAD_REQUEST, "targets must not be empty").into_response();
    }

    let image = match sqlx::query_as::<_, Image>(
        "SELECT * FROM images WHERE name = ? AND version = ?",
    )
    .bind(&req.image_name)
    .bind(&req.image_version)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(i)) => i,
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("image {}-{} not found", req.image_name, req.image_version),
            )
            .into_response()
        }
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    if let Err(msg) = check_group_compat(&state, &image, &req.targets).await {
        return err(StatusCode::BAD_REQUEST, msg).into_response();
    }
    let transport = normalize_transport(req.transport.as_deref(), &state.config);
    match create_task_inner(
        &state,
        &image,
        &mode,
        &req.targets,
        req.subnet.as_deref(),
        &transport,
        0,
    )
    .await
    {
        Ok(task_id) => Json(json!({"ok": true, "task_id": task_id, "transport": transport}))
            .into_response(),
        Err(msg) => err(StatusCode::BAD_REQUEST, msg).into_response(),
    }
}

/// 一键同传：按型号组自动选最新镜像与全部在线机器、预检磁盘容量、自动创建并开传。
pub async fn one_click_task(
    State(state): State<AppState>,
    Json(req): Json<OneClickReq>,
) -> impl IntoResponse {
    let group = norm_group(req.group.as_deref());
    let image = if let (Some(n), Some(v)) = (&req.image_name, &req.image_version) {
        sqlx::query_as::<_, Image>("SELECT * FROM images WHERE name = ? AND version = ?")
            .bind(n)
            .bind(v)
            .fetch_optional(&state.pool)
            .await
    } else if group.is_empty() || group == "default" {
        sqlx::query_as::<_, Image>("SELECT * FROM images ORDER BY id DESC LIMIT 1")
            .fetch_optional(&state.pool)
            .await
    } else {
        sqlx::query_as::<_, Image>(
            "SELECT * FROM images WHERE lower(COALESCE(group_name, 'default')) = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(&group)
        .fetch_optional(&state.pool)
        .await
    };
    let image = match image {
        Ok(Some(i)) => i,
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("型号组 [{}] 尚无可用镜像，请先制作并扫描镜像", group),
            )
            .into_response()
        }
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let img_group = norm_group(image.group_name.as_deref());
    let effective_group = if img_group.is_empty() { "default".to_string() } else { img_group };

    let manifest = match load_manifest(&state.config, &image) {
        Ok(m) => m,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let min_disk = manifest.min_disk_bytes_required();

    let rows = match sqlx::query(
        "SELECT mac, capacity_bytes, current_image_version, group_name, subnet FROM machines ORDER BY mac ASC",
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(r) => r,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let mut targets: Vec<(String, String)> = Vec::new();
    let mut skipped = Vec::new();
    let mut all_have_version = true;
    for r in rows {
        let mac: String = r.get("mac");
        let mgroup = norm_group(r.get::<Option<String>, _>("group_name").as_deref());
        if !effective_group.is_empty()
            && effective_group != "default"
            && !mgroup.is_empty()
            && mgroup != "default"
            && mgroup != effective_group
        {
            continue;
        }
        let cap: Option<i64> = r.get("capacity_bytes");
        if let Some(c) = cap {
            if c > 0 && c < min_disk {
                skipped.push(json!({"mac": mac, "reason": "磁盘容量不足", "capacity_bytes": c, "min_disk_bytes": min_disk}));
                continue;
            }
        }
        let ver: Option<String> = r.get("current_image_version");
        if ver.as_deref().map(str::trim).unwrap_or("").is_empty() {
            all_have_version = false;
        }
        let subnet = r
            .get::<Option<String>, _>("subnet")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_string());
        targets.push((mac, subnet));
    }
    if targets.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("型号组 [{}] 没有可下发的目标机（或磁盘容量均不足，最小需要 {} GiB）", effective_group, min_disk as f64 / 1024.0 / 1024.0 / 1024.0),
        )
        .into_response();
    }

    let mode = match req.mode.as_deref().unwrap_or("auto") {
        "full" => "full",
        "delta" => "delta",
        "auto" => {
            if state.config.delta.enabled && all_have_version {
                "delta"
            } else {
                "full"
            }
        }
        other => return err(StatusCode::BAD_REQUEST, format!("未知模式 {}", other)).into_response(),
    };
    if mode == "delta" && !state.config.delta.enabled {
        return err(StatusCode::BAD_REQUEST, "delta 模式未启用").into_response();
    }

    let transport = normalize_transport(req.transport.as_deref(), &state.config);
    let batch_by_subnet = req
        .batch_by_subnet
        .unwrap_or(state.config.vlan.enabled && state.config.vlan.batch_by_subnet);
    let port_step = state.config.vlan.port_step.max(1) as usize;
    let max_batches = state.config.vlan.max_batches.max(1);

    // 按子网分批：每个 VLAN 一个独立任务、独立 port_shift，避免跨 VLAN 组播互扰
    let mut by_subnet: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (mac, subnet) in targets {
        let key = if batch_by_subnet { subnet } else { "default".into() };
        by_subnet.entry(key).or_default().push(mac);
    }

    let mut batches = Vec::new();
    let mut first_task_id = 0i64;
    let mut total_targets = 0usize;
    for (idx, (subnet, macs)) in by_subnet.into_iter().enumerate() {
        let shift = ((idx % max_batches) * port_step) as u16;
        let task_id = match create_task_inner(
            &state,
            &image,
            mode,
            &macs,
            if batch_by_subnet { Some(&subnet) } else { None },
            &transport,
            shift,
        )
        .await
        {
            Ok(id) => id,
            Err(msg) => return err(StatusCode::BAD_REQUEST, msg).into_response(),
        };
        if first_task_id == 0 {
            first_task_id = task_id;
        }
        total_targets += macs.len();

        let mut receivers = None;
        if transport == "multicast" {
            if mode == "delta" {
                spawn_delta_auto_start(state.clone(), task_id);
            } else {
                match load_bundle(&state, task_id, req.min_receivers).await {
                    Ok(bundle) => {
                        let n = bundle.streams.iter().map(|(_, v)| *v).max().unwrap_or(0);
                        match udpcast::start_task(&state, task_id, bundle.streams).await {
                            Ok(_) => {
                                let ts = now_iso();
                                let _ = sqlx::query(
                                    "UPDATE tasks SET status = 'running', started_at = COALESCE(started_at, ?) WHERE id = ?",
                                )
                                .bind(&ts)
                                .bind(task_id)
                                .execute(&state.pool)
                                .await;
                                receivers = Some(n);
                            }
                            Err(e) => {
                                return err(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    format!("组播启动失败(子网 {}): {}", subnet, e),
                                )
                                .into_response()
                            }
                        }
                    }
                    Err(e) => {
                        return err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("构建组播流失败(子网 {}): {}", subnet, e),
                        )
                        .into_response()
                    }
                }
            }
        }
        batches.push(json!({
            "task_id": task_id,
            "subnet": if batch_by_subnet { json!(subnet) } else { json!(null) },
            "targets": macs.len(),
            "transport": transport,
            "port_shift": shift,
            "receivers": receivers,
            "delta_auto_start": transport == "multicast" && mode == "delta"
        }));
    }

    Json(json!({
        "ok": true,
        "task_id": first_task_id,
        "group": effective_group,
        "image": format!("{}-{}", image.name, image.version),
        "mode": mode,
        "transport": transport,
        "batch_by_subnet": batch_by_subnet,
        "targets": total_targets,
        "min_disk_bytes": min_disk,
        "skipped": skipped,
        "receivers": batches.first().and_then(|b| b.get("receivers")),
        "batches": batches,
        "delta_auto_start": transport == "multicast" && mode == "delta"
    }))
    .into_response()
}

pub async fn get_task_detail(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let task = match sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(t)) => t,
        Ok(None) => return err(StatusCode::NOT_FOUND, "task not found").into_response(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let targets = match sqlx::query_as::<_, TaskTarget>(
        "SELECT * FROM task_targets WHERE task_id = ? ORDER BY mac ASC",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await
    {
        Ok(t) => t,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let stats_path = crate::routes::delta::delta_dir(&state).join(format!("task-{}.stats.json", id));
    let delta_stats = std::fs::read_to_string(&stats_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    Json(json!({"task": task, "targets": targets, "delta_stats": delta_stats})).into_response()
}

pub async fn start_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<Json<StartReq>>,
) -> impl IntoResponse {
    let floor = body.and_then(|b| b.0.min_receivers);
    let bundle = match load_bundle(&state, id, floor).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if bundle.unicast {
        let ts = now_iso();
        let _ = sqlx::query(
            "UPDATE tasks SET status = 'running', started_at = COALESCE(started_at, ?) WHERE id = ?",
        )
        .bind(&ts)
        .bind(id)
        .execute(&state.pool)
        .await;
        return Json(json!({"ok": true, "task_id": id, "receivers": 0, "transport": "unicast"}))
            .into_response();
    }
    let receivers: usize = bundle.streams.iter().map(|(_, n)| *n).max().unwrap_or(0);
    if let Err(e) = udpcast::start_task(&state, id, bundle.streams).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let ts = now_iso();
    let _ = sqlx::query("UPDATE tasks SET status = 'running', started_at = COALESCE(started_at, ?) WHERE id = ?")
        .bind(&ts)
        .bind(id)
        .execute(&state.pool)
        .await;
    Json(json!({"ok": true, "task_id": id, "receivers": receivers})).into_response()
}

pub async fn retry_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<RetryReq>,
) -> impl IntoResponse {
    let targets = match req.targets {
        Some(t) => t.iter().map(|m| m.trim().to_lowercase()).collect::<Vec<_>>(),
        None => match sqlx::query(
            "SELECT mac FROM task_targets WHERE task_id = ? AND status = 'failed'",
        )
        .bind(id)
        .fetch_all(&state.pool)
        .await
        {
            Ok(rows) => rows.iter().map(|r| r.get::<String, _>("mac")).collect::<Vec<_>>(),
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        },
    };
    if targets.is_empty() {
        return err(StatusCode::BAD_REQUEST, "no targets to retry").into_response();
    }

    let ts = now_iso();
    for mac in &targets {
        if let Err(e) = sqlx::query(
            r#"UPDATE task_targets
               SET status = 'pending', stage = 'queued', progress = 0, error = NULL, updated_at = ?
               WHERE task_id = ? AND mac = ?"#,
        )
        .bind(&ts)
        .bind(id)
        .bind(mac)
        .execute(&state.pool)
        .await
        {
            return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
    }

    let bundle = match load_bundle(&state, id, None).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if !bundle.unicast {
        if let Err(e) = udpcast::start_task(&state, id, bundle.streams).await {
            return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
    }
    let _ = sqlx::query("UPDATE tasks SET status = 'running', finished_at = NULL WHERE id = ?")
        .bind(id)
        .execute(&state.pool)
        .await;

    ok().into_response()
}
