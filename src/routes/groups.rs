use crate::config::GroupConfig;
use crate::models::now_iso;
use crate::routes::{err, ok};
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use sqlx::{Row, SqlitePool};

#[derive(Debug, Deserialize)]
pub struct UpsertGroupReq {
    pub name: String,
    #[serde(default)]
    pub match_pattern: String,
    #[serde(default)]
    pub description: Option<String>,
}

pub async fn list_groups(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query("SELECT name, match_pattern, description, created_at FROM groups ORDER BY rowid")
        .fetch_all(&state.pool)
        .await
    {
        Ok(rows) => {
            if rows.is_empty() && !state.config.groups.is_empty() {
                let items: Vec<_> = state
                    .config
                    .groups
                    .iter()
                    .map(|g| {
                        json!({
                            "name": g.name,
                            "match_pattern": g.match_pattern,
                            "description": g.description,
                            "created_at": null
                        })
                    })
                    .collect();
                return Json(json!(items)).into_response();
            }
            let items: Vec<_> = rows
                .iter()
                .map(|r| {
                    json!({
                        "name": r.get::<String, _>("name"),
                        "match_pattern": r.get::<String, _>("match_pattern"),
                        "description": r.get::<Option<String>, _>("description"),
                        "created_at": r.get::<Option<String>, _>("created_at")
                    })
                })
                .collect();
            Json(json!(items)).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn upsert_group(
    State(state): State<AppState>,
    Json(req): Json<UpsertGroupReq>,
) -> impl IntoResponse {
    let name = req.name.trim().to_lowercase();
    if name.is_empty() || name == "default" {
        return err(StatusCode::BAD_REQUEST, "组名不能为空或 default").into_response();
    }
    let ts = now_iso();
    let res = sqlx::query(
        r#"INSERT INTO groups(name, match_pattern, description, created_at)
           VALUES (?, ?, ?, ?)
           ON CONFLICT(name) DO UPDATE SET
             match_pattern = excluded.match_pattern,
             description = excluded.description"#,
    )
    .bind(&name)
    .bind(req.match_pattern.trim())
    .bind(req.description)
    .bind(&ts)
    .execute(&state.pool)
    .await;
    match res {
        Ok(_) => ok().into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn delete_group(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let name = name.trim().to_lowercase();
    if name == "default" {
        return err(StatusCode::BAD_REQUEST, "不能删除 default 组").into_response();
    }
    match sqlx::query("DELETE FROM groups WHERE name = ?")
        .bind(&name)
        .execute(&state.pool)
        .await
    {
        Ok(_) => ok().into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// 按 DMI 型号自动归入型号组；未命中任何规则时归入 default。
/// match_pattern 支持用 | 分隔多个关键字，大小写不敏感子串匹配。
pub async fn resolve_group(
    pool: &SqlitePool,
    config_groups: &[GroupConfig],
    model: &str,
) -> String {
    let rows = sqlx::query("SELECT name, match_pattern FROM groups ORDER BY rowid")
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let rules: Vec<(String, String)> = if rows.is_empty() {
        config_groups
            .iter()
            .map(|g| (g.name.clone(), g.match_pattern.clone()))
            .collect()
    } else {
        rows.iter()
            .map(|r| {
                (
                    r.get::<String, _>("name"),
                    r.get::<String, _>("match_pattern"),
                )
            })
            .collect()
    };
    let lower = model.to_lowercase();
    for (name, pattern) in &rules {
        for token in pattern.split('|') {
            let t = token.trim().to_lowercase();
            if !t.is_empty() && lower.contains(&t) {
                return name.to_lowercase();
            }
        }
    }
    // 若未配置任何匹配规则，但 DMI 型号非空，可用型号本身作为组名实现天然隔离
    if rules.is_empty() {
        let clean: String = model
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        if !clean.is_empty() {
            return clean;
        }
    }
    "default".to_string()
}
