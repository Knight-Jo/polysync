use serde::Deserialize;
use std::path::Path;

// ── Folder type ──

#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FolderType {
    #[default]
    SendReceive,
    SendOnly,
    ReceiveOnly,
}

// ── Server config (4.1) ──

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct TlsConfig {
    pub cert: String,
    pub key: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ServerFolder {
    pub label: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ServerInner {
    pub listen: String,
    pub db_path: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ServerConfig {
    pub server: ServerInner,
    pub tls: TlsConfig,
    #[serde(default)]
    pub folders: Vec<ServerFolder>,
}

impl ServerConfig {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let content = std::fs::read_to_string(path.as_ref())?;
        Ok(toml::from_str(&content)?)
    }

    pub fn parse(s: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(s)?)
    }
}

// ── Client config (4.2) ──

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ClientServer {
    pub address: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct DeviceConfig {
    pub name: String,
    pub cert: String,
    pub key: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ClientFolder {
    pub label: String,
    pub path: String,
    #[serde(default)]
    pub r#type: FolderType,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SyncOptions {
    #[serde(default = "default_full_scan_interval")]
    pub full_scan_interval_s: u64,
}

fn default_full_scan_interval() -> u64 {
    3600
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct VersioningConfig {
    #[serde(default = "default_keep")]
    pub keep: u32,
}

fn default_keep() -> u32 {
    5
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ClientConfig {
    pub server: ClientServer,
    pub device: DeviceConfig,
    #[serde(default)]
    pub folders: Vec<ClientFolder>,
    #[serde(default)]
    pub options: SyncOptions,
    #[serde(default)]
    pub versioning: VersioningConfig,
}

impl ClientConfig {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let content = std::fs::read_to_string(path.as_ref())?;
        Ok(toml::from_str(&content)?)
    }

    pub fn parse(s: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(s)?)
    }
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            full_scan_interval_s: default_full_scan_interval(),
        }
    }
}

impl Default for VersioningConfig {
    fn default() -> Self {
        Self {
            keep: default_keep(),
        }
    }
}

// ── Error ──

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read config file: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid TOML: {0}")]
    Parse(#[from] toml::de::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 4.1: ServerConfig ──

    #[test]
    fn parses_server_config_basic() {
        let toml = r#"
[server]
listen = "0.0.0.0:22000"
db_path = "/var/lib/polysync/server.db"

[tls]
cert = "/etc/polysync/server.crt"
key = "/etc/polysync/server.key"

[[folders]]
label = "Documents"

[[folders]]
label = "Projects"
"#;
        let config = ServerConfig::parse(toml).unwrap();
        assert_eq!(config.server.listen, "0.0.0.0:22000");
        assert_eq!(config.server.db_path, "/var/lib/polysync/server.db");
        assert_eq!(config.tls.cert, "/etc/polysync/server.crt");
        assert_eq!(config.tls.key, "/etc/polysync/server.key");
        assert_eq!(config.folders.len(), 2);
        assert_eq!(config.folders[0].label, "Documents");
        assert_eq!(config.folders[1].label, "Projects");
    }

    #[test]
    fn parses_server_config_no_folders() {
        let toml = r#"
[server]
listen = "0.0.0.0:22000"
db_path = "/tmp/server.db"

[tls]
cert = "/etc/cert.crt"
key = "/etc/key.key"
"#;
        let config = ServerConfig::parse(toml).unwrap();
        assert!(config.folders.is_empty());
    }

    #[test]
    fn server_config_missing_field_is_error() {
        let toml = r#"
[server]
listen = "0.0.0.0:22000"
"#;
        let result = ServerConfig::parse(toml);
        assert!(result.is_err());
    }

    // ── 4.2: ClientConfig ──

    #[test]
    fn parses_client_config_full() {
        let toml = r#"
[server]
address = "192.168.1.100:22000"
fingerprint = "SHA256:abc123..."

[device]
name = "laptop"
cert = "~/.config/polysync/device.crt"
key = "~/.config/polysync/device.key"

[[folders]]
label = "Documents"
path = "/home/user/Documents"
type = "sendreceive"

[[folders]]
label = "Projects"
path = "/home/user/Projects"
type = "sendreceive"

[options]
full_scan_interval_s = 3600

[versioning]
keep = 5
"#;
        let config = ClientConfig::parse(toml).unwrap();
        assert_eq!(config.server.address, "192.168.1.100:22000");
        assert_eq!(config.server.fingerprint, "SHA256:abc123...");
        assert_eq!(config.device.name, "laptop");
        assert_eq!(config.folders.len(), 2);
        assert_eq!(config.folders[0].label, "Documents");
        assert_eq!(config.folders[0].path, "/home/user/Documents");
        assert_eq!(config.folders[0].r#type, FolderType::SendReceive);
        assert_eq!(config.options.full_scan_interval_s, 3600);
        assert_eq!(config.versioning.keep, 5);
    }

    #[test]
    fn parses_folder_types() {
        let toml = r#"
[server]
address = "192.168.1.100:22000"
fingerprint = "SHA256:abc123..."

[device]
name = "test"
cert = "/cert"
key = "/key"

[[folders]]
label = "SendRecv"
path = "/sr"
type = "sendreceive"

[[folders]]
label = "Send"
path = "/s"
type = "sendonly"

[[folders]]
label = "Recv"
path = "/r"
type = "receiveonly"
"#;
        let config = ClientConfig::parse(toml).unwrap();
        assert_eq!(config.folders[0].r#type, FolderType::SendReceive);
        assert_eq!(config.folders[1].r#type, FolderType::SendOnly);
        assert_eq!(config.folders[2].r#type, FolderType::ReceiveOnly);
    }

    #[test]
    fn client_config_defaults() {
        let toml = r#"
[server]
address = "192.168.1.100:22000"
fingerprint = "SHA256:abc123..."

[device]
name = "test"
cert = "/cert"
key = "/key"
"#;
        let config = ClientConfig::parse(toml).unwrap();
        assert!(config.folders.is_empty());
        assert_eq!(config.options.full_scan_interval_s, 3600);
        assert_eq!(config.versioning.keep, 5);
    }

    #[test]
    fn client_config_folder_defaults_type() {
        let toml = r#"
[server]
address = "192.168.1.100:22000"
fingerprint = "SHA256:abc123..."

[device]
name = "test"
cert = "/cert"
key = "/key"

[[folders]]
label = "Docs"
path = "/docs"
"#;
        let config = ClientConfig::parse(toml).unwrap();
        assert_eq!(config.folders[0].r#type, FolderType::SendReceive);
    }
}
