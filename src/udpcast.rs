use crate::state::AppState;
use anyhow::{bail, Context, Result};
use std::path::Path;
use tokio::process::Command;
use tracing::{info, warn};

/// 借鉴 FOG Project `MulticastTask::STREAM_HEADER_FORMAT`（issue #1742）：
/// udpcast 不带元数据，只按流顺序配对。每个流前加固定 128 字节标识头，
/// 客户端先读头校验文件名再交给 partclone，避免掉队接收端把后续分区写错。
pub const STREAM_HEADER_FORMAT: &str = "FOGMC1 %-120s\\n";
pub const STREAM_HEADER_BYTES: usize = 128;

#[derive(Debug, Clone)]
pub struct StreamSpec {
    pub name: String,
    pub file: String,
    pub portbase: u16,
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn log_dir(state: &AppState) -> std::path::PathBuf {
    let base = Path::new(&state.config.paths.images_dir)
        .parent()
        .unwrap_or(Path::new("/opt/clone"));
    base.join("logs")
}

pub async fn stop_task(state: &AppState, task_id: i64) {
    let mut guard = state.udp.lock().await;
    if let Some(children) = guard.remove(&task_id) {
        for mut child in children {
            if let Err(e) = child.kill().await {
                warn!("kill udp-sender for task {} failed: {}", task_id, e);
            }
            let _ = child.wait().await;
        }
    }
}

pub async fn start_task(
    state: &AppState,
    task_id: i64,
    streams: Vec<(StreamSpec, usize)>,
) -> Result<()> {
    stop_task(state, task_id).await;

    let logs = log_dir(state);
    std::fs::create_dir_all(&logs).context("create udpcast log dir")?;
    let mut children = Vec::new();

    for (s, expected) in &streams {
        let receivers = (*expected).max(state.config.udpcast.min_receivers_default);
        if !Path::new(&s.file).is_file() {
            bail!("image file missing: {}", s.file);
        }
        if s.name.len() > 120 || s.name.contains('\n') {
            bail!("invalid stream name for 128-byte header: {}", s.name);
        }
        let log_path = logs.join(format!("udp-task{}-{}.log", task_id, s.name));
        let err_file = std::fs::File::create(&log_path)?;

        // 通过 stdin 发送「128B 流标识头 + 镜像内容」，不用 --file。
        // udp-sender 对单个 --file 之后的参数会忽略，多段拼接只能用 stdin。
        let script = format!(
            "{{ printf {} {}; cat {}; }} | udp-sender --portbase {} --min-receivers {} --nokbd --autostart --ttl 4 --interface {}",
            sh_quote(STREAM_HEADER_FORMAT),
            sh_quote(&s.name),
            sh_quote(&s.file),
            s.portbase,
            receivers.max(1),
            sh_quote(&state.config.network.interface),
        );

        let child = Command::new("sh")
            .arg("-c")
            .arg(&script)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::from(err_file))
            .spawn()
            .with_context(|| format!("spawn udp-sender for {}", s.name))?;
        info!(
            "udp-sender started task={} stream={} portbase={} receivers={} header={}B",
            task_id, s.name, s.portbase, receivers, STREAM_HEADER_BYTES
        );
        children.push(child);
    }

    state.udp.lock().await.insert(task_id, children);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_exactly_128_bytes() {
        // printf 'FOGMC1 %-120s\n' 展开为 7 + 120 + 1 = 128 字节
        let rendered = format!("FOGMC1 {:<120}\n", "root.ext4.img");
        assert_eq!(rendered.len(), STREAM_HEADER_BYTES);
        assert!(rendered.starts_with("FOGMC1 "));
        assert!(rendered.trim_end().ends_with("root.ext4.img"));
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
    }
}
