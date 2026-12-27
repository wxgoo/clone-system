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
    /// 跨 VLAN / 多子网同传配置
    #[serde(default)]
    pub vlan: VlanConfig,
    /// 型号组初始规则；运行时可通过 /api/groups 动态维护
    #[serde(default)]
    pub groups: Vec<GroupConfig>,
    pub partition_template: PartitionTemplate,
}

/// 跨 VLAN 同传：按子网分批下发，端口错开，组播失败可回退 HTTP 单播。
#[derive(Debug, Clone, Deserialize)]
pub struct VlanConfig {
    /// 是否启用跨 VLAN 能力（关闭时完全保持单 VLAN 行为）
    #[serde(default)]
    pub enabled: bool,
    /// 一键同传按客户端子网分批（每个 VLAN 独立任务、独立端口组）
    #[serde(default = "default_true")]
    pub batch_by_subnet: bool,
    /// 客户端 udpcast 组播失败时自动回退 HTTP 单播
    #[serde(default = "default_true")]
    pub unicast_fallback: bool,
    /// 默认传输方式：auto / multicast / unicast
    #[serde(default = "default_auto")]
    pub default_transport: String,
    /// 相邻批次的 portbase 间隔（udpcast 每流约占 4 个端口，10 足够）
    #[serde(default = "default_port_step")]
    pub port_step: u16,
    /// 最多支持的批次数（防止端口溢出 u16）
    #[serde(default = "default_max_batches")]
    pub max_batches: usize,
}

fn default_true() -> bool {
    true
}
fn default_auto() -> String {
    "auto".into()
}
fn default_port_step() -> u16 {
    10
}
fn default_max_batches() -> usize {
    16
}

impl Default for VlanConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            batch_by_subnet: true,
            unicast_fallback: true,
            default_transport: default_auto(),
            port_step: default_port_step(),
            max_batches: default_max_batches(),
        }
    }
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
    /// true = dnsmasq 仅作 PXE proxy DHCP，IP/网关/DNS 由各 VLAN 原有 DHCP 下发
    #[serde(default)]
    pub proxy_dhcp: bool,
    /// DHCP Relay 模式下额外地址池（格式同 dhcp_range）
    #[serde(default)]
    pub dhcp_relay_ranges: Vec<String>,
    /// 从客户端 IP 推导 VLAN/子网的前缀长度（默认 /24）
    #[serde(default = "default_prefix_len")]
    pub vlan_prefix_len: u8,
}

fn default_prefix_len() -> u8 {
    24
}

/// 根据 IPv4 与前缀长度推导子网标识，例如 192.168.20.35 + 24 → "192.168.20.0/24"。
/// 供按 VLAN 分批与隔离校验使用；无效 IP 返回 None。
pub fn subnet_of(ip: Option<&str>, prefix_len: u8) -> Option<String> {
    let ip = ip?.trim();
    let parts: Vec<u8> = ip.split('.').map(|p| p.parse::<u8>().ok()).collect::<Option<_>>()?;
    if parts.len() != 4 {
        return None;
    }
    let addr = u32::from_be_bytes([parts[0], parts[1], parts[2], parts[3]]);
    let len = prefix_len.min(32);
    let mask = if len == 0 { 0 } else { u32::MAX << (32 - len) };
    let net = addr & mask;
    Some(format!(
        "{}.{}.{}.{}/{}",
        (net >> 24) & 0xff,
        (net >> 16) & 0xff,
        (net >> 8) & 0xff,
        net & 0xff,
        len
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subnet_of_derives_vlan_prefix() {
        assert_eq!(subnet_of(Some("192.168.20.35"), 24), Some("192.168.20.0/24".into()));
        assert_eq!(subnet_of(Some("10.12.7.9"), 16), Some("10.12.0.0/16".into()));
        assert_eq!(subnet_of(Some("192.168.20.35"), 32), Some("192.168.20.35/32".into()));
        assert_eq!(subnet_of(Some("not-an-ip"), 24), None);
        assert_eq!(subnet_of(None, 24), None);
    }
}
