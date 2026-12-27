use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct GroupConfig {
    pub name: String,
    /// DMI 型号关键字，多个用 | 分隔，任一命中即归入该组
    #[serde(default)]
    pub match_pattern: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub server: ServerConfig,
    pub network: NetworkConfig,
    pub paths: PathsConfig,
    pub udpcast: UdpcastConfig,
    #[serde(default)]
    pub delta: DeltaConfig,
    /// 型号组初始规则；运行时可通过 /api/groups 动态维护
    #[serde(default)]
    pub groups: Vec<GroupConfig>,
    pub partition_template: PartitionTemplate,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct DeltaConfig {
    pub enabled: bool,
    pub delta_portbase: u16,
    pub ready_timeout_seconds: u64,
    pub chunk_dir: String,
    pub index_dir: String,
    pub max_index_bytes: u64,
}

impl Default for DeltaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            delta_portbase: 9002,
            ready_timeout_seconds: 900,
            chunk_dir: "chunks".into(),
            index_dir: "cdc".into(),
            max_index_bytes: 268435456,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub public_ip: String,
    pub token: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct NetworkConfig {
    pub interface: String,
    pub dhcp_range: String,
    pub gateway: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct PathsConfig {
    pub images_dir: String,
    pub http_root: String,
    pub tftp_root: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct UdpcastConfig {
    pub base_portbase: u16,
    pub efi_portbase: u16,
    pub min_receivers_default: usize,
    pub timeout_seconds: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct PartitionTemplate {
    pub os: String,
    pub disk: String,
    pub alignment: String,
    pub partitions: Vec<PartitionSpec>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct PartitionSpec {
    pub index: u32,
    #[serde(rename = "type")]
    pub part_type: String,
    /// 可选起始偏移（如 "1MiB"、"301MiB"）；省略时由 sgdisk 自动对齐
    #[serde(default)]
    pub start: Option<String>,
    pub size: String,
    pub fs: String,
    pub label: String,
    pub restore: bool,
    pub image: Option<String>,
    pub format: Option<bool>,
}

#[allow(dead_code)]
impl Config {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let cfg: Config = serde_yaml::from_str(&text)?;
        Ok(cfg)
    }

    pub fn server_url(&self) -> String {
        format!("http://{}:{}", self.server.public_ip, self.server.port)
    }

    pub fn image_dir(&self, name: &str) -> String {
        format!("{}/{}", self.paths.images_dir.trim_end_matches('/'), name)
    }
}

pub fn ensure_dirs(cfg: &Config) -> anyhow::Result<()> {
    for dir in [
        &cfg.paths.images_dir,
        &cfg.paths.http_root,
        &cfg.paths.tftp_root,
    ] {
        if !Path::new(dir).exists() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let log_dir = Path::new(&cfg.paths.images_dir)
        .parent()
        .unwrap_or(Path::new("/opt/clone"))
        .join("logs");
    std::fs::create_dir_all(log_dir)?;
    Ok(())
}
