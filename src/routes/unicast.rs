//! HTTP 单播流式下发（跨 VLAN 组播不可达时的兜底通道）。
//! 与 udpcast 组播共用同一个 128 字节 FOGMC1 流标识头，客户端复用同一套校验逻辑。

use crate::models::Image;
use crate::routes::load_manifest;
use crate::state::AppState;
use crate::udpcast::STREAM_HEADER_BYTES;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use futures_util::StreamExt;
use std::path::Path as FsPath;
use tokio_util::io::ReaderStream;

fn check_token(state: &AppState, headers: &HeaderMap) -> Result<(), StatusCode> {
    let provided = headers
        .get("x-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if provided != state.config.server.token {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

async fn stream_with_header(path: &FsPath, name: &str) -> Result<Body, StatusCode> {
    if name.len() > 120 || name.contains('\n') {
        return Err(StatusCode::BAD_REQUEST);
    }
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let header = Bytes::from(format!("FOGMC1 {:<120}\n", name));
    debug_assert_eq!(header.len(), STREAM_HEADER_BYTES);
    let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(header) })
        .chain(ReaderStream::new(file));
    Ok(Body::from_stream(stream))
}

fn finish(body: Result<Body, StatusCode>) -> axum::response::Response {
    match body {
        Ok(b) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            b,
        )
            .into_response(),
        Err(code) => code.into_response(),
    }
}

/// GET /api/images/:id/file/:name —— 下载镜像内某个分区文件（128B 头 + 文件内容）
pub async fn image_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, name)): Path<(i64, String)>,
) -> impl IntoResponse {
    if let Err(code) = check_token(&state, &headers) {
        return code.into_response();
    }
    let image = match sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(i)) => i,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let manifest = match load_manifest(&state.config, &image) {
        Ok(m) => m,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    // 只允许下载 manifest 中登记的文件，彻底避免路径穿越
    let allowed = manifest.files.iter().any(|f| f.name == name);
    if !allowed {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = FsPath::new(&image.path).join(&name);
    finish(stream_with_header(&path, &name).await)
}

/// GET /api/tasks/:id/delta-file —— 下载该任务的 CDC 差异包（128B 头 + 包内容）
pub async fn delta_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_token(&state, &headers) {
        return code.into_response();
    }
    let path = crate::routes::delta::delta_package_path(&state, id);
    finish(stream_with_header(&path, &format!("task-{}.delta", id)).await)
}
