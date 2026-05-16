# 阶段 9：客户端

## 概述

阶段 9 实现了 `polysync-client` 完整二进制程序，由 5 个核心模块组成：本地数据库（`db`）、TLS 连接（`conn`）、同步引擎（`syncer`）、文件监控（`watcher`）、本地 REST API（`api`），以及入口组装（`main`）。客户端负责本地文件变更检测、同步负载构建、远端同步接收与应用、文件系统实时监控。

共 37 个客户端测试，全部通过。加上库 75 个、服务器 48 个，项目总测试数 160。

## 模块架构

```
src/bin/client/
├── main.rs    # CLI 参数解析 + 状态组装 + API 启动 + 监控循环
├── db.rs      # SQLite schema（2 表）+ 完整 CRUD
├── conn.rs    # TLS 客户端配置构建 + 服务器连接
├── syncer.rs  # 变更扫描 + 负载构建 + 远端同步应用
├── watcher.rs # notify 文件系统实时监控
└── api.rs     # 本地 REST API（/api/status, /api/folders）
```

## 核心数据结构

### 客户端数据库 Schema

2 张表，与服务器端的 5 表 schema 互补：

| 表名 | 用途 | 主键 |
|------|------|------|
| `files` | 本地文件同步状态（大小、哈希、mtime、版本） | `id AUTOINCREMENT`, `UNIQUE(folder_label, path)` |
| `mtimes` | 文件修改时间快照（变更检测基准） | `(folder_label, path)` |

```sql
CREATE TABLE IF NOT EXISTS files (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_label TEXT NOT NULL,
    path         TEXT NOT NULL,
    size         INTEGER NOT NULL DEFAULT 0,
    hash         TEXT NOT NULL DEFAULT '',
    mtime        INTEGER NOT NULL DEFAULT 0,
    version_json TEXT NOT NULL DEFAULT '{}',
    UNIQUE(folder_label, path)
);

CREATE TABLE IF NOT EXISTS mtimes (
    folder_label TEXT NOT NULL,
    path         TEXT NOT NULL,
    mtime        INTEGER NOT NULL,
    PRIMARY KEY (folder_label, path)
);
```

### SyncPayload

同步负载结构，包含一次文件同步所需的全部元数据和内容：

```rust
pub struct SyncPayload {
    pub folder_label: String,  // 同步文件夹标签
    pub name: String,          // 相对路径
    pub size: u64,             // 文件大小
    pub hash: String,          // SHA-256 十六进制
    pub mtime: i64,            // 修改时间（Unix 时间戳）
    pub modified_by: String,   // 修改设备 ID
    pub deleted: bool,         // 是否删除操作
    pub version_json: String,  // 版本向量 JSON
    pub data: Vec<u8>,         // 文件内容
}
```

### ApplyResult

接收同步后的三态结果：

```rust
pub enum ApplyResult { Accepted, Rejected, Conflict }
```

### ClientState

客户端共享状态，注入本地 REST API handler：

```rust
pub struct ClientState {
    pub db: Mutex<Connection>,
    pub device_id: String,
    pub folders: Vec<String>,  // 配置的同步文件夹标签列表
}
```

## 核心算法

### prepare_changes — 变更检测与负载构建

这是客户端同步引擎的核心 pipeline，共 6 步：

```
1. 从 DB 读取上次 mtime 快照
   ↓
2. scanner::scan_folder() 扫描当前文件系统
   ↓
3. scanner::detect_changes() 比对快照与当前状态
   ↓  (生成 FileChanges { added, modified, deleted })
4. 对每个 added/modified 文件：scanner::hash_file() 计算 SHA-256
   ↓
5. 从 DB 读取当前版本向量 → increment(device_id) → 序列化
   ↓
6. 组装 SyncPayload（含文件内容 data 字段）
```

**关键细节**：构建 `prev_mtimes` HashMap 时，需要从 `files` 表读取 `size` 字段。因为 `scanner::detect_changes()` 同时比较 mtime 和 size，仅靠 mtime 不足以判断文件是否变更（例如内容替换为相同长度的不同内容，mtime 变化但 size 可能相同；反之 size 相同但 mtime 不同也应触发同步）。

```rust
let prev_mtimes: HashMap<PathBuf, MtimeEntry> = db::list_mtimes(conn, folder_label)?
    .into_iter()
    .map(|(path, mtime)| {
        let size = db::get_file(conn, folder_label, &path)
            .ok().flatten().map(|f| f.size).unwrap_or(0);
        (PathBuf::from(&path), MtimeEntry { mtime, size })
    })
    .collect();
```

### apply_incoming — 远端同步应用

```
接收 SyncMeta + data
  ↓
解析 incoming_version
  ↓
从 DB 读取 local_version
  ↓
incoming_version.relation(&local_version):
  ├─ Dominated → Rejected（本地更新，跳过）
  ├─ Equal     → Accepted（相同，但仍写入以同步内容）
  ├─ Dominates → Accepted（远端更新，接受）
  └─ Concurrent → Conflict（并发修改，标记冲突但仍接受）
  ↓
Accepted/Conflict 时：
  1. 如本地文件存在 → archive_version() 归档到 .stversions/
  2. 如 deleted=true → 删除文件
  3. 否则写入新内容（自动创建父目录）
  4. 更新 DB：upsert_file + upsert_mtime
```

### FsEvent 监控

使用 `notify` crate 的 `RecommendedWatcher` 实现递归目录监控：

```rust
pub enum FsEvent {
    Changed(PathBuf),  // 文件创建或修改
    Removed(PathBuf),  // 文件删除
}
```

隐藏文件（`.` 开头）和 `.stignore` 在回调中直接过滤，不产生事件。watcher 生命周期通过 `tokio::spawn` + `std::future::pending()` 保持存活。

## 遇到的难点与解决方案

### 1. mtime 快照的 size 字段缺失导致误报变更

**问题**：`prepare_changes` 测试 `no_changes_when_mtimes_match` 失败。原因是构建 `prev_mtimes` 时 `size` 硬编码为 0，而 `detect_changes` 同时比较 mtime 和 size，导致 size 不匹配误报为 modified。

**解决**：在构建 `prev_mtimes` 时，额外查询 `files` 表获取已知文件大小。

### 2. rustls CryptoProvider 未安装

**问题**：TLS 测试全部 panic：`Could not automatically determine the process-level CryptoProvider`。虽然 `Cargo.toml` 启用了 `ring` feature，但 rustls 0.23 需要显式调用安装。

**解决**：在测试模块中使用 `std::sync::Once` 确保 `rustls::crypto::ring::default_provider().install_default()` 在首次测试前调用一次。

### 3. notify watcher 生命周期管理

**问题**：`RecommendedWatcher` 在 `watch_folder` 函数返回后会被 drop，导致监控停止。但函数需要返回 `mpsc::Receiver` 供调用方消费事件。

**解决**：将 `watcher` move 到 `tokio::spawn` 的异步任务中，以 `std::future::pending()` 保持存活，与返回的 `mpsc::UnboundedReceiver` 生命周期绑定。接收方 drop 时 spawn 的任务也随之取消。

### 4. 接收文件时父目录不存在

**问题**：接收嵌套路径文件（如 `sub/deep/file.txt`）时，父目录可能不存在导致写入失败。

**解决**：在 `apply_incoming` 中写入前调用 `std::fs::create_dir_all(parent)` 确保父目录存在。

## 本地 REST API

| 方法 | 路径 | 功能 |
|------|------|------|
| GET | `/api/status` | 设备 ID、各文件夹文件数、运行时间 |
| GET | `/api/folders` | 列出监控的文件夹及文件数 |

默认监听 `127.0.0.1:22001`。

## 测试覆盖

| 模块 | 测试数 | 覆盖内容 |
|------|--------|----------|
| db.rs | 15 | Schema 初始化、文件 CRUD（upsert/get/delete/list）、mtime 管理、持久化 roundtrip |
| conn.rs | 3 | TLS 配置构建、无效密钥拒绝、真实 TLS 握手（spawn 测试服务器） |
| syncer.rs | 10 | prepare_changes：新文件检测、无变更、删除检测、空目录；apply_incoming：新文件写入、本地优先拒绝、更新归档、删除、嵌套路径、并发冲突 |
| watcher.rs | 5 | 新建/修改/删除检测、隐藏文件过滤、嵌套目录 |
| api.rs | 4 | /api/status 200、/api/folders 200、文件夹文件计数 |

总计 37 个客户端测试，加 75 个库测试 + 48 个服务器测试，共 160 测试全通过。
