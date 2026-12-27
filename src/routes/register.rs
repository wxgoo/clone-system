use crate::models::now_iso;
use crate::routes::groups::resolve_group;
use crate::state::AppState;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Deserialize)]
pub struct RegisterReq {
    pub mac: String,
    pub ip: Option<String>,
    pub disk: Option<String>,
    pub capacity_bytes: Option<i64>,
    pub uefi: Option<i64>,
    pub current_image_version: Option<String>,
    /// PXE 命令行 clone_group= 手动指定；优先于 DMI 自动匹配
    pub group: Option<String>,
    /// 客户端读取 /sys/class/dmi/id 拼接的型号串
    pub model: Option<String>,
    /// 可选：PXE 命令行 clone_vlan= 手动指定 VLAN 标识；否则按 IP 前缀推导
    pub vlan: Option<String>,
}

pub async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterReq>,
) -> impl IntoResponse {
    if req.mac.trim().is_empty() {
        return crate::routes::err(axum::http::StatusCode::BAD_REQUEST, "mac is required")
            .into_response();
    }
    let ts = now_iso();
    let model = req.model.as_deref().unwrap_or("").trim().to_string();
    let subnet = req
        .vlan
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| {
            crate::config::subnet_of(req.ip.as_deref(), state.config.network.vlan_prefix_len)
        })
        .unwrap_or_else(|| "default".to_string());
    let group = match req.group.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(g) => g.to_lowercase(),
        None => {
            let model_for_match = if model.is_empty() {
                " ".to_string()
            } else {
                model.clone()
            };
            resolve_group(&state.pool, &state.config.groups, &model_for_match).await
        }
    };
    let res = sqlx::query(
        r#"INSERT INTO machines(mac, ip, disk, capacity_bytes, uefi, status,
                                current_image_version, last_seen, group_name, model, subnet)
           VALUES (?, ?, ?, ?, ?, 'idle', ?, ?, ?, ?, ?)
           ON CONFLICT(mac) DO UPDATE SET
             ip=excluded.ip, disk=excluded.disk, capacity_bytes=excluded.capacity_bytes,
             uefi=excluded.uefi, last_seen=excluded.last_seen,
             group_name=excluded.group_name, model=excluded.model, subnet=excluded.subnet,
             current_image_version=COALESCE(excluded.current_image_version, machines.current_image_version)"#,
    )
    .bind(&req.mac)
    .bind(&req.ip)
    .bind(&req.disk)
    .bind(req.capacity_bytes)
    .bind(req.uefi.unwrap_or(1))
    .bind(&req.current_image_version)
    .bind(&ts)
    .bind(&group)
    .bind(&model)
    .bind(&subnet)
    .execute(&state.pool)
    .await;

    match res {
        Ok(_) => Json(json!({"ok": true, "group": group, "model": model, "subnet": subnet})).into_response(),
        Err(e) => {
            tracing::error!("register failed: {}", e);
            crate::routes::err(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                .into_response()
        }
    }
}
