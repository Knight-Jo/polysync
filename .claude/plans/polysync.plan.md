# Plan: PolySync 局域网文件同步工具

**Source Spec**: `spec.md`
**Complexity**: Large
**Methodology**: TDD（测试驱动开发），每步先写测试，确认失败，再写实现，确认通过

## Summary

实现一个 Rust 局域网文件同步工具，单 crate 多 binary（`polysync-server` + `polysync-client`）。基于 TCP + TLS + JSON 协议，文件级同步，版本向量冲突仲裁，SQLite 存储元数据。共 10 个 Phase，41 个原子任务，每个任务遵循 RED → GREEN → REFACTOR。

## Patterns to Mirror

| Category | Convention |
|----------|-----------|
| Naming | `snake_case` 模块/函数，`PascalCase` 类型，`camelCase` JSON 字段 |
| Error handling | `anyhow`（应用层）+ `thiserror`（库层），禁止 `unwrap()` 在非测试代码 |
| Logging | `tracing` crate，`info!`/`debug!`/`error!` 宏 |
| Data access | 每个 DB 操作函数接收 `&Connection`，调用方管理事务 |
| Tests | `#[cfg(test)]` mod 与源码同文件；集成测试在 `tests/` 目录 |
| Assertions | 先写测试 → `cargo test` 确认失败 → 实现 → `cargo test` 确认通过 |

---

## Files to Create

| File | Purpose |
|------|---------|
| `Cargo.toml` | 项目依赖 + `[[bin]]` 声明 |
| `src/lib.rs` | 库根，声明共享模块 |
| `src/model/mod.rs` | VersionVector, FileInfo, 冲突仲裁逻辑 |
| `src/protocol/mod.rs` | 消息类型定义 + 帧读写 |
| `src/config/mod.rs` | TOML 配置解析 |
| `src/scanner/mod.rs` | 文件遍历 + SHA-256 |
| `src/ignore/mod.rs` | .stignore 解析与匹配 |
| `src/versioner/mod.rs` | .stversions 版本归档 |
| `src/bin/server/main.rs` | 服务器入口 |
| `src/bin/server/auth.rs` | TLS + 设备白名单 |
| `src/bin/server/db.rs` | 服务器 DB schema + CRUD |
| `src/bin/server/coordinator.rs` | 同步协调（接收/比对/广播） |
| `src/bin/server/api.rs` | REST API（axum） |
| `src/bin/client/main.rs` | 客户端入口 |
| `src/bin/client/watcher.rs` | 文件系统监控 |
| `src/bin/client/syncer.rs` | 客户端同步引擎 |
| `src/bin/client/db.rs` | 客户端 DB schema + CRUD |
| `src/bin/client/api.rs` | 本地 REST API |
| `tests/integration/` | 端到端集成测试 |

---

## Tasks

### Phase 1: 项目骨架（无依赖）

**目标**：`cargo build` 编译通过，`cargo test` 运行

#### Task 1.1: 创建 Cargo.toml + 目录结构
- **RED**: 无需测试（骨架）
- **GREEN**: 创建 `Cargo.toml`（含 `[[bin]]` 声明、所有依赖），创建 `src/lib.rs`（空 crate 声明），创建 `src/bin/server/main.rs` 和 `src/bin/client/main.rs`（仅 `fn main() {}`），创建所有空 `mod.rs`
- **REFACTOR**: 无
- **Validate**: `cargo build` 成功，两个 binary 编译通过

#### Task 1.2: 验证测试框架
- **RED**: 在 `src/lib.rs` 添加 `#[cfg(test)] mod tests { #[test] fn it_works() { assert!(false); } }`
- **GREEN**: 修改测试为 `assert!(true)`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

---

### Phase 2: 数据模型 `src/model/`（Phase 1 完成后）

**目标**：VersionVector 和 FileInfo 完整可用

#### Task 2.1: ShortID 类型
- **RED**: 写测试 — 从 hex 字符串创建 ShortID，Display 格式为 hex
- **GREEN**: 实现 `ShortID(u64)` newtype，`FromStr` 解析 hex，`Display` 输出 hex
- **REFACTOR**: 确保 `#[derive(Serialize, Deserialize)]`
- **Validate**: `cargo test` 通过

#### Task 2.2: VersionVector — 创建与递增
- **RED**: 写测试 — 新建空向量、`increment(short_id)` 后该计数器为 1、再次递增为 2、不同设备独立计数
- **GREEN**: 实现 `VersionVector(HashMap<ShortID, u64>)`，`new()`, `increment(&mut self, id: &ShortID)`, `get(&self, id: &ShortID) -> u64`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 2.3: VersionVector — 比较（支配/被支配/并发）
- **RED**: 写 3 组测试 — (a) A={a:5,b:3} 支配 B={a:4,b:2}；(b) B 支配 A（反向）；(c) A={a:5,b:1}, B={a:4,b:2} → 并发
- **GREEN**: 实现 `dominates(&self, other: &Self) -> bool`，`compare(&self, other: &Self) -> Ordering`
- **REFACTOR**: 提取比较逻辑为独立函数便于测试
- **Validate**: `cargo test` 通过

#### Task 2.4: VersionVector — JSON 序列化往返
- **RED**: 写测试 — 构造 VersionVector → serde_json::to_string → serde_json::from_str → 断言与原始一致
- **GREEN**: 添加序列化自定义，将 `HashMap<ShortID, u64>` 序列化为 `{"hex": counter}` 格式
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 2.5: FileInfo 结构
- **RED**: 写测试 — 构造 FileInfo，序列化为 JSON 与 spec 3.3 格式一致，反序列化回来一致
- **GREEN**: 实现 `FileInfo` struct（name, size, hash, mtime, version, modified_by, deleted），`#[derive(Serialize, Deserialize)]`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

---

### Phase 3: 协议层 `src/protocol/`（Phase 2 完成后）

**目标**：消息类型定义 + 帧编解码

#### Task 3.1: 消息类型枚举
- **RED**: 写测试 — 各消息类型 JSON 序列化/反序列化往返（hello, hello_ok, hello_err, sync, ping, pong）
- **GREEN**: 实现 `Message` enum with `#[serde(tag = "type")]`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 3.2: SyncMeta 元数据结构
- **RED**: 写测试 — SyncMeta JSON 与 spec 3.3 示例一致（含 version 字段）
- **GREEN**: 实现 `SyncMeta { folder, name, size, hash, mtime, version, modified_by, deleted }`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 3.3: FrameWriter — 写帧
- **RED**: 写测试 — 构造 SyncMeta + 文件字节 → 写入 `Vec<u8>` → 验证 `[4B meta_len][JSON][8B data_len][data]` 格式（大端序）
- **GREEN**: 实现 `FrameWriter::write_sync_frame(&mut writer, meta: &SyncMeta, data: &[u8])`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 3.4: FrameReader — 读帧
- **RED**: 写测试 — 构造合法帧字节 → 读取 → 验证 meta 和 data 正确；构造截断帧 → 验证返回错误
- **GREEN**: 实现 `FrameReader::read_sync_frame(&mut reader) -> Result<(SyncMeta, Vec<u8>)>`
- **REFACTOR**: 错误类型用 `thiserror`
- **Validate**: `cargo test` 通过

#### Task 3.5: 文本行消息读写（Hello/Ping/Pong）
- **RED**: 写测试 — 写 Hello 消息（JSON + '\n'）到 writer → 读回 → 验证
- **GREEN**: 实现 `write_line(&mut writer, msg: &Message)` 和 `read_line(&mut reader) -> Result<Message>`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

---

### Phase 4: 配置解析（Phase 2 完成后，可与 Phase 3 并行）

#### Task 4.1: ServerConfig 解析
- **RED**: 写测试 — 构造 spec 6.1 的 TOML → 解析为 ServerConfig → 验证 listen, db_path, tls, folders
- **GREEN**: 实现 `ServerConfig` + `serde(Deserialize)` + `from_file(path)`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 4.2: ClientConfig 解析
- **RED**: 写测试 — 构造 spec 6.2 的 TOML → 解析为 ClientConfig → 验证 server, device, folders, options, versioning
- **GREEN**: 实现 `ClientConfig` + `serde(Deserialize)` + `from_file(path)`
- **REFACTOR**: FolderType 枚举（sendreceive/sendonly/receiveonly）
- **Validate**: `cargo test` 通过

---

### Phase 5: 文件扫描 `src/scanner/`（Phase 2 完成后，可与 Phase 3/4 并行）

#### Task 5.1: SHA-256 文件哈希
- **RED**: 写测试 — 创建临时文件写入 "hello world" → `hash_file(path)` → 与已知 sha256sum 比对
- **GREEN**: 实现 `hash_file(path) -> Result<String>`（十六进制），分块读取
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 5.2: 目录扫描
- **RED**: 写测试 — 创建临时目录（含嵌套目录、多文件）→ `scan_folder(root, ignores)` → 验证返回路径和 mtime
- **GREEN**: 实现 `scan_folder(root, ignores) -> Vec<ScannedFile>`（`ScannedFile { path, size, mtime }`）
- **REFACTOR**: 使用 `walkdir` 或手动递归
- **Validate**: `cargo test` 通过

#### Task 5.3: 变更检测
- **RED**: 写测试 — 已有 mtimes 快照 → 扫描目录 → 检测新增、修改（mtime 变）、删除
- **GREEN**: 实现 `detect_changes(previous: &HashMap<PathBuf, MtimeEntry>, current: &[ScannedFile]) -> FileChanges`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

---

### Phase 6: 忽略模式 `src/ignore/`（独立，可与 2-5 并行）

#### Task 6.1: 模式解析
- **RED**: 写测试 — `.stignore` 文本 → 解析出模式列表，处理 `#` 注释、`!` 否定、`//` 行尾注释、空行
- **GREEN**: 实现 `IgnorePatterns::parse(content: &str) -> Result<Self>`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 6.2: 模式匹配
- **RED**: 写测试 — `*`, `**`, `?`, `[abc]`, `!` 否定优先级场景
- **GREEN**: 实现 `IgnorePatterns::is_ignored(&self, path: &str) -> bool`
- **REFACTOR**: 使用 `glob-match` 或正则
- **Validate**: `cargo test` 通过

---

### Phase 7: 文件版本化 `src/versioner/`（独立，可与 2-6 并行）

#### Task 7.1: 版本文件命名
- **RED**: 写测试 — 给定路径和日期 → 生成 `.stversions/report.txt~20260514T143052.v`
- **GREEN**: 实现 `version_path(original, stversions_dir, time) -> PathBuf`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 7.2: 版本归档 + 清理
- **RED**: 写测试 — 创建临时文件 → `archive_version(file, keep=3)` 执行 4 次 → 验证最旧版本被清理
- **GREEN**: 实现 `archive_version(file, stversions_dir, keep)` — 复制 + 清理超出数量的旧版本
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

---

### Phase 8: 服务器端（Phase 3-5 完成后）

**目标**：完整可运行的 `polysync-server`

#### Task 8.1: 服务器 DB schema 初始化
- **RED**: 写测试 — 打开临时 SQLite → `init_db(&conn)` → 验证 devices, folders, subscriptions, global_files, schema_version 表存在
- **GREEN**: 实现 `init_db(conn)`，所有 CREATE TABLE IF NOT EXISTS
- **REFACTOR**: 使用 schema_version 表做 migration
- **Validate**: `cargo test` 通过

#### Task 8.2: 服务器 DB CRUD — devices
- **RED**: 写测试 — insert_device → get_device → list_devices → delete_device → 重复插入报错
- **GREEN**: 实现 `insert_device`, `get_device`, `list_devices`, `delete_device`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 8.3: 服务器 DB CRUD — folders / subscriptions / global_files
- **RED**: 写测试 — 创建 folder → 订阅 device → insert global_file → query by folder → update
- **GREEN**: 实现相关 CRUD 函数
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 8.4: TLS 证书生成
- **RED**: 写测试 — 生成 CA → 签发服务器证书和客户端证书 → 验证 TLS 连接可建立
- **GREEN**: 实现 `generate_ca()`, `issue_server_cert()`, `issue_client_cert()` 使用 `rcgen`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过（`tokio::test`）

#### Task 8.5: 连接处理 — Hello 握手
- **RED**: 写测试 — 模拟客户端连接 → 验证白名单设备收到 hello_ok；非白名单收到 hello_err
- **GREEN**: 实现 `handle_connection(stream)` — TLS accept → 读 hello → 查白名单 → 回复
- **REFACTOR**: 提取 `verify_device(cert_der, db)`
- **Validate**: `cargo test` 通过

#### Task 8.6: 同步协调器 — 版本向量比对
- **RED**: 写测试 — 客户端推送 version={a:5,b:3}，全局={a:4,b:2} → Accept；反向 → Reject；并发 → Conflict
- **GREEN**: 实现 `process_sync_meta(client_meta, global) -> SyncDecision`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 8.7: 同步协调器 — 冲突仲裁
- **RED**: 写测试 — 4 级仲裁覆盖：并发+hash同→无冲突；hash不同+mtime晚→胜出；mtime同→ShortID胜出
- **GREEN**: 实现 `resolve_conflict(a, b) -> (winner, loser)`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 8.8: 同步协调器 — 转发
- **RED**: 写测试 — A 推送 sync 帧 → 服务器接受 → 向 B 的连接转发同一帧
- **GREEN**: 实现 `ConnectionRegistry` + `broadcast_to_subscribers(folder_id, sender_id, frame)`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 8.9: REST API 端点
- **RED**: 写测试 — 启动 axum 测试服务器 + 临时 DB → 每个端点验证 200 + JSON
- **GREEN**: 实现 /api/status, /api/devices, /api/folders, /api/folders/:id/files, /api/folders/:id/conflicts
- **REFACTOR**: 提取 AppState
- **Validate**: `cargo test` 通过

#### Task 8.10: 服务器 main.rs 组装
- **RED**: 无需测试
- **GREEN**: 读 server.toml → 初始化 DB → 加载白名单 → 启动 TCP listener + REST API（tokio::join!）
- **REFACTOR**: 无
- **Validate**: `cargo build --bin polysync-server` 成功

---

### Phase 9: 客户端（Phase 3-5, 7 完成后）

**目标**：完整可运行的 `polysync-client`

#### Task 9.1: 客户端 DB 初始化 + CRUD
- **RED**: 写测试 — init_db → insert/get/update/delete file → upsert/get mtime
- **GREEN**: 实现 files 表和 mtimes 表 schema + CRUD
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 9.2: 客户端 TLS 连接
- **RED**: 写测试 — 加载客户端证书 → 连接 TLS server → handshake 成功
- **GREEN**: 实现 `connect_to_server(address, tls_config) -> Result<TlsStream>`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过（需配合测试服务器）

#### Task 9.3: 同步引擎 — 扫描 + 上传
- **RED**: 写测试 — 临时文件夹 + 文件 → 扫描检测变更 → 构建 SyncMeta → SHA-256 → 发送帧 → 验证接收端收到
- **GREEN**: 实现 `scan_and_upload(folder, conn, stream)` — 检测 → hash → 递增 version → 构建帧 → 发送
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 9.4: 同步引擎 — 接收 + 写入
- **RED**: 写测试 — 接收 Sync 帧 → 版本比较 → 接受则 archive + 写入 + 更新 DB；本地支配则跳过
- **GREEN**: 实现 `receive_and_apply(sync_meta, data, folder_path, conn)`
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过

#### Task 9.5: 文件系统监控
- **RED**: 写测试 — 临时文件夹 → 启动 watcher → 创建/修改/删除文件 → 收到事件
- **GREEN**: 使用 `notify` crate 实现 `watch_folder(path, tx)` + 事件去抖
- **REFACTOR**: 无
- **Validate**: `cargo test` 通过（`tokio::test` + timeout）

#### Task 9.6: 客户端 REST API
- **RED**: 写测试 — GET /api/status → 200 + JSON
- **GREEN**: 实现 /api/status 和 /api/folders 端点
- **REFACTOR**: 提取 ClientState
- **Validate**: `cargo test` 通过

#### Task 9.7: 客户端 main.rs 组装
- **RED**: 无需测试
- **GREEN**: 读 client.toml → 初始化 DB → 加载证书 → 连接服务器 → 启动 syncer + watcher + REST API
- **REFACTOR**: 重连逻辑
- **Validate**: `cargo build --bin polysync-client` 成功

---

### Phase 10: 集成测试（Phase 8 + 9 完成后）

#### Task 10.1: 服务器 + 单客户端完整流程
- **RED**: 写测试 — 启动服务器（临时 DB + 临时证书）→ 客户端连接 → 创建文件 → 验证服务器 global_files 更新
- **GREEN**: 集成测试（`tests/integration/` 目录）
- **REFACTOR**: 提取测试工具函数
- **Validate**: `cargo test --test integration` 通过

#### Task 10.2: 两客户端同步
- **RED**: 写测试 — 服务器运行 → A 创建文件 → B 连接 → B 收到 sync 帧 → B 获得文件
- **GREEN**: 扩展集成测试
- **REFACTOR**: 无
- **Validate**: `cargo test --test integration` 通过

#### Task 10.3: 冲突检测与仲裁
- **RED**: 写测试 — A 修改 file.txt → 同步 → B 并发修改 → 上传 → 冲突仲裁 → A 收到 winner，B 生成冲突副本
- **GREEN**: 扩展集成测试
- **REFACTOR**: 无
- **Validate**: `cargo test --test integration` 通过

---

## Validation

```bash
# 每个 Phase 完成后执行
cargo test                    # 所有单元测试 + 集成测试通过
cargo build --bin polysync-server   # 服务器编译通过
cargo build --bin polysync-client   # 客户端编译通过
cargo clippy -- -D warnings  # 无 clippy 警告
```

## Risks

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| TLS 证书管理复杂度超预期 | Medium | Phase 8.4 尽早验证 `rcgen` 自签名流程，如困难则降级为纯 TCP + 共享密钥 |
| `notify` 跨平台事件差异 | Medium | 仅关注 Linux inotify，Windows/macOS 延后 |
| SQLite 并发问题 | Low | 单 writer 模式，读写分离 |
| 大文件内存占用 | Low | streaming SHA-256 + streaming 写入 |
| 版本向量 JSON 序列化性能 | Low | 文件数量级，serde_json 足矣 |

## Acceptance

- [ ] `cargo test` 全绿
- [ ] `cargo clippy` 无警告
- [ ] 服务器 + 2 客户端手动 E2E 通过（新增/修改/删除文件同步）
- [ ] 冲突场景手动验证通过
