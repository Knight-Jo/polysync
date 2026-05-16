# 阶段 4：配置解析

## 概述

阶段 4 实现了 PolySync 的 TOML 配置文件解析层。服务器和客户端各有独立的配置结构体，通过 serde 自动反序列化。配置错误在进程启动时即被发现，不会在运行时才暴露。

## 服务器配置

```toml
[server]
listen = "0.0.0.0:22000"
db_path = "/var/lib/polysync/server.db"

[tls]
cert = "/etc/polysync/server.crt"
key = "/etc/polysync/server.key"

[[folders]]
label = "Documents"
```

对应 Rust：

```rust
pub struct ServerConfig {
    pub server: ServerInner,           // listen + db_path
    pub tls: TlsConfig,                // cert + key
    #[serde(default)]
    pub folders: Vec<ServerFolder>,    // 文件夹标签列表
}
```

服务器配置仅包含文件夹**标签**（label），不包含路径——因为服务器不存储文件内容，只做同步协调和转发。

## 客户端配置

```rust
pub struct ClientConfig {
    pub server: ClientServer,           // address + fingerprint
    pub device: DeviceConfig,           // name + cert + key
    #[serde(default)]
    pub folders: Vec<ClientFolder>,
    #[serde(default)]
    pub options: SyncOptions,           // 默认 3600s 全量扫描
    #[serde(default)]
    pub versioning: VersioningConfig,   // 默认 keep=5
}
```

所有可选 section 都有 `#[serde(default)]` 和合理的默认值。

## 核心设计

### 1. 枚举的 serde 映射

```rust
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum FolderType {
    SendReceive,
    SendOnly,
    ReceiveOnly,
}
```

`#[serde(rename_all = "lowercase")]` 将 Rust 的 PascalCase 变体映射为 TOML 中的小写字符串：`SendReceive` ↔ `"sendreceive"`。这是 Rust 命名惯例与配置文件惯例之间的标准桥接。

### 2. 默认值函数

```rust
fn default_full_scan_interval() -> u64 { 3600 }
fn default_keep() -> u32 { 5 }

pub struct SyncOptions {
    #[serde(default = "default_full_scan_interval")]
    pub full_scan_interval_s: u64,
}
```

`#[serde(default = "fn_name")]` 指定一个函数生成默认值，比 `#[serde(default)]` 更灵活。

### 3. Default trait 与 serde 默认值的一致性

```rust
impl Default for SyncOptions {
    fn default() -> Self {
        Self { full_scan_interval_s: default_full_scan_interval() }
    }
}
```

`Default` 实现调用与 serde 相同的默认值函数，确保两种构造方式行为一致。

## 遇到的难点

### 难点：Rust 关键字作为 TOML 字段名

**问题**：`type` 是 Rust 保留关键字，不能直接作为字段名。

**解决方案**：使用原始标识符 `r#type`：

```rust
pub struct ClientFolder {
    pub r#type: FolderType,  // TOML 中仍是 "type"
}
```

`r#` 前缀告诉 Rust 将随后的标识符视为普通名称。serde 自动处理映射——TOML 中字段名仍是 `type`。

## 测试策略

7 个测试覆盖：完整解析、空文件夹、缺少必需字段、三种文件夹类型、默认值、类型默认值。

## 模块位置

`config` 完全独立，无内部依赖，仅被 `server/main.rs` 和 `client/main.rs` 在启动时调用。
