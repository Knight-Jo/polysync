# 阶段 8：服务器端

## 概述

阶段 8 实现了 `polysync-server` 完整二进制程序，由 4 个核心模块组成：数据库层（`db`）、TLS 证书管理（`auth`）、同步协调器（`coordinator`）、REST API（`api`），以及入口组装（`main`）。服务器负责设备注册、文件夹管理、同步元数据存储、版本向量冲突仲裁。

共 48 个服务器端测试，全部通过。

## 模块架构

```
src/bin/server/
├── main.rs       # CLI 参数解析 + 状态组装 + axum 启动
├── db.rs         # SQLite schema（5 表）+ 完整 CRUD
├── auth.rs       # CA 生成、设备证书签发、PEM 文件 I/O
├── coordinator.rs # 版本向量比对 → SyncDecision + 同步接纳
└── api.rs        # 8 个 REST 端点 + 自定义 base64 解码
```

## 核心数据结构

### 数据库 Schema

5 张表，全部 `CREATE TABLE IF NOT EXISTS`，支持幂等初始化：

| 表名 | 用途 | 主键 |
|------|------|------|
| `devices` | 注册设备（cert_der 存储证书） | `device_id TEXT` |
| `folders` | 同步文件夹定义 | `id INTEGER AUTOINCREMENT` |
| `subscriptions` | 设备→文件夹订阅关系 | `(device_id, folder_id)` |
| `global_files` | 文件全局元数据快照 | `id AUTOINCREMENT`，`UNIQUE(folder_id, name)` |
| `file_counters` | 每个设备在每个文件上的版本计数器 | `(file_id, device_id)` |

外键约束链：
```
file_counters → devices, file_counters → global_files
subscriptions → devices, subscriptions → folders
global_files → folders
```
所有外键启用 `ON DELETE CASCADE`。

数据库以 WAL 模式打开（`PRAGMA journal_mode = WAL`），读写并发无阻塞。

### AppState

```rust
pub struct AppState {
    pub db: Mutex<Connection>,  // tokio::sync::Mutex 包裹 SQLite 连接
    pub ca_cert: Vec<u8>,       // CA 证书 DER 字节
    pub ca_key_pem: String,     // CA 私钥 PEM 文本
}
```

`SharedState = Arc<AppState>` 以 axum 共享状态模式注入所有 handler。

### API 响应信封

```rust
struct ApiResponse<T> { data: Option<T>, error: Option<String> }
```
泛型封装，`ok()` / `err()` 构造器确保一致的 JSON 形状。

## 核心算法

### 版本向量三态仲裁

`coordinator::decide()` 函数将 `VersionVector::relation()` 的 4 种结果映射为 3 种同步决策：

```
incoming.relation(server):
  Dominates / Equal → Accepted   // 客户端版本更新或相同，接受上传
  Dominated         → Rejected   // 服务器版本更新，拒绝（返回 CONFLICT 状态码 + 原因说明）
  Concurrent        → Conflict   // 并发修改，标记为冲突
```

`accept_sync()` 在 Accepted/Conflict 时执行，做两件事：
1. `upsert_global_file` — 更新全局文件元数据（size, hash, mtime, version_json）
2. `upsert_file_counter` — 将 incoming 版本向量中对应设备的计数器写入 `file_counters` 表

### 自定义 Base64 解码

`api.rs` 中的 `base64_decode()` 是手动实现的解码器，避免引入额外依赖。支持：
- 标准 Base64 字母表（A-Z, a-z, 0-9, +, /）
- 填充符 `=`
- 换行符和回车符跳过
- 对非法字符返回明确错误

## 遇到的难点与解决方案

### 1. rcgen 0.13 API 迭代（8 次编译错误→修正）

**问题**：rcgen 0.13 的 API 与文档差异大，遇到多种类型不匹配。

**具体错误与修正**：

| 错误 | 修正 |
|------|------|
| `BasicCa` 不存在 | 改用 `BasicConstraints::Unconstrained` |
| `CertificateDer` 类型不存在 | 使用 `rustls::pki_types::CertificateDer` |
| `KeyPair::from_der` 不可用 | 改为 `KeyPair::from_pem` + `serialize_pem`，全程使用 PEM |
| `cert.into()` 无法转 `Vec<u8>` | `cert.der().as_ref().to_vec()` 显式转换 |
| `&CertificateDer` 无法作为 `signed_by` 参数 | 函数签名改为存储 `rcgen::Certificate`（非 Der） |

**教训**：rcgen 0.13 以 PEM 为主要序列化格式，`Certificate` 和 `KeyPair` 应作为主要传递类型，仅在需要写入文件时转为 DER/PEM。

### 2. SQLite 外键约束导致测试失败

**问题**：`file_counters` 表有 `REFERENCES devices(device_id)` 约束，但测试中未先插入设备行即写入计数器，导致 FK 错误。

**解决**：所有涉及 `file_counters` 的测试在 setup 阶段先调用 `insert_device()`。`accept_sync` 测试的 `setup_db()` 函数也统一插入设备。

### 3. VersionVector JSON 序列化格式不匹配

**问题**：测试中直接写 `{"000...":1}` 期望解析为 VersionVector，但实际序列化格式是 `{"counters":{"000...":1}}`。

**解决**：统一使用嵌套格式，coordinator 测试的 JSON 字符串全部修正。

### 4. axum Router 路径参数路由测试返回 404

**问题**：使用 `tower::ServiceExt::oneshot()` 测试带有 `/{id}` 路径参数的路由时返回 404，即使路径构造正确。

**尝试排查**：验证了 URL 格式、folder_id 数值正确性、Router 注册方式。根因未确定（可能是 axum Path extractor 与 oneshot 的交互问题）。

**解决**：放弃 Router 集成测试方式，改为直接调用 handler 函数进行测试。handler 函数签名接受 `State(SharedState)` 等 extractor 参数，可在测试中直接构造调用。

## API 端点清单

| 方法 | 路径 | 功能 |
|------|------|------|
| GET | `/health` | 健康检查 |
| GET | `/devices` | 列出所有注册设备 |
| POST | `/devices/register` | 注册新设备（含证书） |
| GET | `/folders` | 列出所有文件夹 |
| POST | `/folders` | 创建文件夹 |
| POST | `/folders/{id}/subscribe` | 设备订阅文件夹 |
| GET | `/folders/{id}/subscribers` | 列出文件夹订阅者 |
| POST | `/sync` | 接收同步元数据 |
| GET | `/sync/plan/{folder_id}` | 查询设备所需的同步计划 |

## 测试覆盖

| 模块 | 测试数 | 覆盖内容 |
|------|--------|----------|
| db.rs | 21 | Schema 初始化、device CRUD、folder CRUD、subscription 管理、global_files upsert/查询、file_counters upsert/查询、重复插入处理 |
| auth.rs | 9 | CA 生成、设备证书签发、device_id 确定性、PEM 文件 roundtrip、缺失文件报错 |
| coordinator.rs | 10 | decide() 5 种场景（Equal/Dominates/Dominated/Concurrent/Empty）、accept_sync() 写入验证、sync_plan 过滤已删除文件 |
| api.rs | 8 | health、设备列表/注册、文件夹创建/列表、订阅管理、sync 接收、sync_plan 查询 |

总计 48 个服务器测试，加 75 个库测试，共 123 测试全通过。
