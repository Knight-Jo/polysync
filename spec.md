# 规格说明：Rust 局域网文件同步工具（代号："PolySync"）

## 1. 项目概述

面向个人局域网环境的客户端-服务器文件同步工具，使用 Rust 实现。一台小型服务器作为中心同步节点，多台客户端设备通过 TCP/TLS 连接服务器，实现指定文件夹的自动同步。

**目标场景**：单用户、3-5 台设备、局域网环境。

### 1.1 设计原则

1. **简单优先**。功能满足个人使用即可，不做企业级抽象。配置文件驱动。
2. **客户端-服务器**。服务器是同步协调中心，设备间不直接通信。
3. **安全传输**。TLS 加密通信，设备证书互认。
4. **默认安全**。删除文件进入版本目录，不直接抹除。
5. **最终一致**。各设备文件在同步完成后收敛到相同状态。

---

## 2. 核心架构

```
局域网内
┌──────────────────────────────────────┐
│           PolySync Server            │
│  ┌──────────┬──────────┬───────────┐ │
│  │ TLS 认证  │ 同步协调  │  REST API │ │
│  ├──────────┴──────────┴───────────┤ │
│  │          SQLite 数据库           │ │
│  │   设备表 / 文件夹表 / 文件索引表  │ │
│  └──────────────────────────────────┘ │
└────────────────┬─────────────────────┘
                 │ TCP + TLS
     ┌───────────┼───────────┐
     ▼           ▼           ▼
┌─────────┐ ┌─────────┐ ┌─────────┐
│ 客户端 A │ │ 客户端 B │ │ 客户端 C │
│ 文件监控 │ │ 文件监控 │ │ 文件监控 │
│ 本地 DB  │ │ 本地 DB  │ │ 本地 DB  │
│ 同步引擎 │ │ 同步引擎 │ │ 同步引擎 │
└─────────┘ └─────────┘ └─────────┘
```

### 2.1 进程模型

- **服务器**：单一守护进程，监听 TCP 端口，维护 SQLite 数据库
- **客户端**：单一守护进程，监控本地文件变更，与服务器通信
- **CLI**：集成在二进制中，用于启动、管理操作

### 2.2 项目结构

单 crate，多 binary target。共享逻辑放在 `src/` 库层，服务器和客户端入口各自在 `src/bin/` 下。

```
Cargo.toml                   # 单一依赖管理
src/
├── lib.rs                   # 库根：re-export 共享模块
├── protocol/                # 协议（消息类型、帧读写）
│   └── mod.rs
├── model/                   # 数据模型（VersionVector, FileInfo）
│   └── mod.rs
├── scanner/                 # 文件扫描 + SHA-256 计算
│   └── mod.rs
├── versioner/               # 文件版本化
│   └── mod.rs
├── ignore/                  # .stignore 模式匹配
│   └── mod.rs
├── config/                  # 配置解析
│   └── mod.rs
├── bin/
│   ├── server/
│   │   ├── main.rs          # 服务器入口
│   │   ├── auth.rs          # TLS 认证 + 设备白名单
│   │   ├── coordinator.rs   # 同步协调（版本合并、冲突仲裁）
│   │   ├── db.rs            # 服务器端数据库操作
│   │   └── api.rs           # REST API 端点
│   └── client/
│       ├── main.rs          # 客户端入口
│       ├── watcher.rs       # 文件系统监控
│       ├── syncer.rs        # 同步引擎（扫描、推送、拉取）
│       ├── db.rs            # 客户端本地数据库
│       └── api.rs           # 本地 REST API
└── tests/
    └── integration/
```

```toml
# Cargo.toml
[package]
name = "polysync"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "polysync-server"
path = "src/bin/server/main.rs"

[[bin]]
name = "polysync-client"
path = "src/bin/client/main.rs"

[dependencies]
# 见第 14 节技术栈
```

编译产出两个独立二进制，共享代码编译一次。

---

## 3. 同步协议

基于 TCP + JSON 的文本协议。每个 TCP 连接经历三个阶段：TLS 握手 → Hello → Sync 流。

### 3.1 连接建立

```
客户端                           服务器
   |                               |
   |--- TCP 连接 ----------------->|
   |<-- TLS 握手 ----------------->|  (双向证书验证)
   |--- Hello ------------------->|  (JSON 单行)
   |<-- Hello --------------------|  (JSON 单行)
   |<-- Sync + 文件数据流 -------->|  (双向)
   |--- Ping -------------------->|  (心跳)
   |<-- Pong ---------------------|
```

### 3.2 Hello 消息

客户端 → 服务器：
```json
{"type":"hello","device_id":"abc123...","name":"laptop","version":"0.1.0"}
```

服务器 → 客户端（连接被接受）：
```json
{"type":"hello_ok","session":"sess-001","server_version":"0.1.0"}
```

服务器 → 客户端（设备不在白名单）：
```json
{"type":"hello_err","reason":"device not authorized"}
```

Hello 后服务器立即开始推送该客户端落后于全局索引的 Sync 消息流。

### 3.3 Sync 消息 —— 唯一的数据传输消息

双向，结构为 **JSON 头 + 文件字节流**：

```
┌─────────── 4 字节 ──────────┬──── meta_len 字节 ────┬──────── 8 字节 ─────────┬─── data_len 字节 ──┐
│  meta_len (u32, 大端)       │  JSON 元数据 (UTF-8)  │  data_len (u64, 大端)    │  文件原始字节        │
└─────────────────────────────┴──────────────────────┴─────────────────────────┴────────────────────┘
```

- `meta_len`：JSON 元数据的字节长度（不含自身这 4 字节）
- `data_len`：文件内容的字节长度（不含自身这 8 字节）
- 文件删除时：`data_len = 0`，`"deleted": true`

**JSON 元数据**：
```json
{
  "type": "sync",
  "folder": "Documents",
  "name": "projects/report.pdf",
  "size": 123456,
  "hash": "d4e5f6...",
  "mtime": 1715600000,
  "version": {"abc123": 5, "def456": 3},
  "modified_by": "abc123",
  "deleted": false
}
```

字段说明：

| 字段 | 类型 | 说明 |
|------|------|------|
| `folder` | string | 文件夹标签 |
| `name` | string | 文件夹内相对路径 |
| `size` | u64 | 文件字节数 |
| `hash` | string | 文件完整内容的 SHA-256 十六进制 |
| `mtime` | i64 | 文件修改时间（Unix 秒） |
| `version` | object | 版本向量，key 为 ShortID 十六进制，value 为 u64 计数器 |
| `modified_by` | string | 本次修改设备的 ShortID 十六进制 |
| `deleted` | bool | 是否已删除 |

### 3.4 Ping / Pong

```
客户端: {"type":"ping"}
服务器: {"type":"pong"}
```

每 30 秒一次。60 秒无消息视为断连。

### 3.5 消息类型汇总

| 消息 | 方向 | 用途 |
|------|------|------|
| `hello` | C→S | 握手（设备 ID、名称、版本） |
| `hello_ok` | S→C | 握手成功，开始同步 |
| `hello_err` | S→C | 握手拒绝 |
| `sync` | C↔S | 文件同步数据（上传或下发） |
| `ping` | C→S | 心跳 |
| `pong` | S→C | 心跳响应 |

**共 6 种 JSON 消息，其中 `sync` 带二进制尾部。**

### 3.6 同步流程

**客户端上传**：
```
客户端检测到本地文件变更
  → 扫描变更文件，SHA-256 整个文件，递增自身版本计数器
  → 构建 Sync 帧（JSON 头 + 文件字节流）
  → 发送到服务器
  → 服务器比对版本向量：
      客户端版本支配全局版本 → 接受，更新全局索引
      版本向量并发 → 冲突，按仲裁规则裁决
      客户端版本被支配 → 拒绝（客户端过期）
  → 服务器向其他在线订阅客户端转发 Sync 帧
```

**客户端接收**：
```
服务器推送 Sync 帧
  → 客户端读取 JSON 元数据
  → 比对本地文件：
      服务器版本支配本地版本 → 接受，写入文件
      服务器版本与本地版本并发 → 冲突，按仲裁规则处理
      服务器版本被本地支配 → 忽略（本地版本更新）
  → 更新本地文件索引
```

### 3.7 设备身份

- DeviceID = SHA-256（DER 编码的 X.509 证书）
- ShortID = DeviceID 的前 8 字节，解释为 uint64，十六进制表示
- 服务器维护设备证书白名单（通过 REST API 管理）
- 不在白名单的设备 TLS 握手后立即收到 `hello_err` 并断开

---

## 4. 同步引擎

### 4.1 客户端状态机

```
         ┌──────────┐
  ┌──────│  空闲    │◄─────────┐
  │      └────┬─────┘          │
  │   [文件系统事件/定时器]      │
  │           ▼                │
  │      ┌──────────┐          │
  │      │  扫描中   │          │
  │      └────┬─────┘          │
  │    [发现本地变更]           │
  │           ▼                │
  │      ┌──────────┐          │
  │      │  上传中   │          │
  │      └────┬─────┘          │
  │           │                │
  │    [收到服务器 Sync 帧]     │
  │           ▼                │
  │      ┌──────────┐          │
  └─────►│  接收中   │──────────┘
         └──────────┘
```

### 4.2 版本向量与冲突解决

每个文件有一个 **版本向量**（`Version`）：`{device ShortID → counter}` 的映射。

**规则**：设备修改自己的文件时递增自己的计数器。
```
version.increment(my_short_id)
```

**版本向量比较**：

| 比较结果 | 条件 | 含义 |
|----------|------|------|
| A 支配 B | 所有设备 A.counter >= B.counter，且至少一个 A.counter > B.counter | A 是 B 的后续版本 |
| B 支配 A | 同上反向 | B 是 A 的后续版本 |
| 并发 | 互不支配 | 同一文件在不同设备上各自修改 |

**冲突解决（服务器端 4 级仲裁）**：
1. 若版本向量并发 → 比较 `hash`（SHA-256）→ 相同则内容一致，无冲突
2. hash 不同 → 比较 `mtime`（修改时间）→ 晚者胜出
3. mtime 相同 → 字典序比较 ShortID → 较大者胜出
4. 失败方重命名为 `<filename>.sync-conflict-<date>T<time>-<device-short-id><ext>`，存入 `.stversions/`

### 4.3 文件夹类型

| 类型 | 行为 |
|------|------|
| `SendReceive` | 完全双向同步（默认） |
| `SendOnly` | 仅上传本地变更，不接收远程 |
| `ReceiveOnly` | 仅接收远程变更，本地上报 |

---

## 5. 数据库设计

### 5.1 服务器端（`server.db`）

```sql
-- 受信设备
CREATE TABLE devices (
    device_id TEXT PRIMARY KEY,    -- 证书 SHA-256 十六进制
    name TEXT NOT NULL,            -- 设备名称
    cert_der BLOB NOT NULL,        -- X.509 证书 DER 编码
    created_at INTEGER NOT NULL
);

-- 文件夹定义
CREATE TABLE folders (
    id TEXT PRIMARY KEY,           -- 文件夹标签 SHA-256 十六进制
    label TEXT NOT NULL            -- 文件夹标签
);

-- 哪些设备参与哪些文件夹（从配置文件加载）
CREATE TABLE subscriptions (
    folder_id TEXT NOT NULL REFERENCES folders(id),
    device_id TEXT NOT NULL REFERENCES devices(device_id),
    PRIMARY KEY (folder_id, device_id)
);

-- 全局文件索引（服务器权威视图）
CREATE TABLE global_files (
    folder_id TEXT NOT NULL REFERENCES folders(id),
    name TEXT NOT NULL,            -- 文件夹内相对路径
    size INTEGER NOT NULL DEFAULT 0,
    hash TEXT NOT NULL,            -- 完整文件 SHA-256 十六进制
    mtime INTEGER NOT NULL,        -- 修改时间（Unix 秒）
    version TEXT NOT NULL,         -- JSON 编码的版本向量
    modified_by TEXT NOT NULL,     -- 最后修改设备 ShortID
    deleted INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (folder_id, name)
);

-- 元数据
CREATE TABLE schema_version (version INTEGER NOT NULL);
```

### 5.2 客户端本地（`client.db`）

```sql
-- 本地文件索引
CREATE TABLE files (
    name TEXT PRIMARY KEY,         -- 文件夹内相对路径
    size INTEGER NOT NULL DEFAULT 0,
    hash TEXT NOT NULL,            -- SHA-256 十六进制
    mtime INTEGER NOT NULL,        -- Unix 秒
    version TEXT NOT NULL,         -- JSON 编码的版本向量
    deleted INTEGER NOT NULL DEFAULT 0
);

-- 修改时间快速索引（检测文件系统变更，避免全量扫描）
CREATE TABLE mtimes (
    path TEXT PRIMARY KEY,         -- 绝对路径
    mtime INTEGER NOT NULL,
    size INTEGER NOT NULL
);

-- 元数据
CREATE TABLE schema_version (version INTEGER NOT NULL);
```

### 5.3 关键设计决策

- 服务器 `global_files` 以 `(folder_id, name)` 为主键，存储全局最新版本
- 版本向量以 JSON 编码存储在 `version` 列（SQLite 无原生 map 类型）
- 客户端 `files` 记录本地每个文件的状态，用于版本向量比对
- `mtimes` 表允许客户端通过 `stat()` 快速判断哪些文件发生了变更，无需每次全量哈希
- 服务器不持久存储文件内容，仅作为转发代理

---

## 6. 配置

### 6.1 服务器（`server.toml`）

```toml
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
```

### 6.2 客户端（`client.toml`）

```toml
[server]
address = "192.168.1.100:22000"
fingerprint = "SHA256:abc123..."   # 服务器证书指纹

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
full_scan_interval_s = 3600       # 全量扫描间隔
[versioning]
keep = 5                           # 保留最近 5 个版本
```

---

## 7. REST API

### 7.1 服务器 API

#### 设备管理

| 方法 | 路径 | 描述 |
|------|------|------|
| GET | `/api/devices` | 列出受信设备 |
| POST | `/api/devices` | 添加受信设备（提交证书） |
| DELETE | `/api/devices/:id` | 移除设备 |

#### 文件夹与同步状态

| 方法 | 路径 | 描述 |
|------|------|------|
| GET | `/api/status` | 在线设备数、文件夹数、运行时间 |
| GET | `/api/folders` | 文件夹列表及其最新同步时间 |
| GET | `/api/folders/:id/files` | 某文件夹全局文件列表 |
| GET | `/api/folders/:id/conflicts` | 某文件夹的冲突文件列表 |
| POST | `/api/folders/:id/conflicts/:name/resolve` | 手动解决某文件冲突 |

### 7.2 客户端本地 API

仅绑定 `127.0.0.1:8384`：

| 方法 | 路径 | 描述 |
|------|------|------|
| GET | `/api/status` | 连接状态、运行时间 |
| GET | `/api/folders` | 各文件夹同步状态（已同步文件数、最后同步时间） |

---

## 8. 事件系统

客户端本地事件，通过 `/api/status` 轮询或日志输出：

| 事件 | 触发时机 |
|------|----------|
| `connected` | 与服务器建立连接 |
| `disconnected` | 与服务器断开 |
| `sync_started` | 开始一轮同步 |
| `synced` | 单个文件同步完成 |
| `sync_done` | 一轮同步完成 |
| `conflict` | 本地文件被覆盖，旧版本已备份 |

无独立事件总线。客户端在控制台输出带时间戳的文本日志。

---

## 9. 安全

### 9.1 传输安全

- TLS 1.3，双向证书验证（mTLS）
- 服务器维护证书白名单
- 客户端验证服务器证书指纹

### 9.2 设备认证

- 客户端首次运行自动生成自签名 X.509 证书
- 服务器管理员通过 REST API 将设备证书加入白名单
- 无用户名密码，设备证书即身份

### 9.3 静态数据

- 文件存储在本地磁盘，依赖操作系统文件权限
- 服务器不持久存储文件内容，仅在内存中转发

---

## 10. 文件版本化

文件被覆盖前，原文件移动到 `.stversions/` 目录：

```
.stversions/
├── report.txt~20260513T143052.v
└── report.txt~20260512T091500.v
```

保留最近 N 个版本（配置项 `versioning.keep`，默认 5）。超出数量的旧版本自动删除。

---

## 11. 忽略模式

支持 `.stignore` 文件，置于文件夹根目录：

- `*` 匹配除 `/` 外的任意字符
- `**` 匹配包括 `/` 在内的任意字符
- `?` 匹配除 `/` 外的单个字符
- `#` 注释
- `!` 否定模式
- `//` 行尾注释

---

## 12. 测试策略

| 级别 | 内容 | 方式 |
|------|------|------|
| 单元测试 | 忽略模式匹配、冲突判断、帧编解码 | `#[test]` |
| 集成测试 | 扫描器、数据库操作、协议往返 | 各模块 `#[cfg(test)]` |
| E2E | 1 服务器 + 3 客户端完整同步 | 手动或脚本启动 |

---

## 13. v1 不做

- 块级增量同步（文件级已足够）
- Web 管理后台
- 用户账号系统
- QUIC 连接
- 移动端支持
- 压缩传输

---

## 14. 技术栈

| 功能域 | Crate |
|--------|-------|
| 异步运行时 | `tokio` |
| TLS | `rustls`, `rcgen` |
| HTTP 服务 | `axum` |
| 序列化 | `serde`, `serde_json` |
| 配置解析 | `toml` |
| 数据库 | `rusqlite` |
| 哈希 | `sha2` |
| 日志 | `tracing` |
| CLI 参数 | `clap` |
| 文件监控 | `notify` |

**共 11 个主要依赖。**

---

## 15. 术语表

| 术语 | 定义 |
|------|------|
| **服务器** | 中心同步协调节点 |
| **客户端** | 运行同步守护进程的设备 |
| **DeviceID** | X.509 证书的 SHA-256 十六进制串 |
| **ShortID** | DeviceID 的前 8 字节 |
| **文件夹** | 同步的目录树，由标签标识 |
| **版本向量** | 每设备计数器映射（`{ShortID → counter}`），用于冲突检测 |
| **全局索引** | 服务器维护的文件夹最新文件列表 |
| **Sync 帧** | 协议数据单元：JSON 元数据 + 文件字节流 |
| **.stignore** | 排除文件模式 |
| **.stversions** | 旧版本归档目录 |
