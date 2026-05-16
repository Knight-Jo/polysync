# 阶段 10：集成测试

## 概述

阶段 10 实现了服务器端集成测试，覆盖完整的客户端-服务器交互流程、多设备同步、并发冲突检测与仲裁。共 9 个集成测试，全部通过。

项目总测试数：169（75 库 + 57 服务器 + 37 客户端）。

## 测试架构

集成测试位于 `src/bin/server/integration_tests.rs`，作为 `#[cfg(test)]` 模块编译到 `polysync-server` 二进制中。测试通过直接调用 handler 函数（`pub(crate)` 可见性）来模拟完整的 HTTP 请求-响应周期，并通过数据库查询验证副作用。

### 为什么放在 binary 而非 `tests/` 目录

服务器模块（`api`, `db`, `coordinator`, `auth`）定义在 binary crate 内部而非库中。Rust 的 `tests/` 目录只能访问库的公共 API，无法导入 binary 内部模块。因此集成测试必须作为 binary 内部的测试模块存在。

### Handler 可见性调整

为支持集成测试调用，将以下类型的可见性从私有提升为 `pub(crate)`：

- **请求类型**：`RegisterDeviceRequest`, `CreateFolderRequest`, `SubscribeRequest`, `SyncRequest`, `SyncPlanQuery`
- **响应类型**：`ApiResponse<T>`
- **Handler 函数**：`health`, `list_devices`, `register_device`, `list_folders`, `create_folder`, `subscribe_to_folder`, `list_subscribers`, `receive_sync`, `sync_plan`

### 测试辅助函数

```rust
fn setup() -> Arc<api::AppState>               // 创建内存数据库 + 初始化 schema
async fn register(state, id, name)              // 注册设备
async fn create_folder(state, label) -> i64     // 创建文件夹，返回 ID
async fn subscribe(state, device_id, folder_id) // 订阅设备到文件夹
async fn receive_sync(state, ...) -> StatusCode // 发送同步负载
async fn get_sync_plan(state, folder_id, device_id) -> StatusCode // 查询同步计划
```

每个测试独立创建 `AppState`（包含内存 SQLite 数据库），确保测试间完全隔离。

## 测试用例

### 10.1：服务器 + 单客户端完整流程

#### full_client_lifecycle
端到端流程：注册设备 → 创建文件夹 → 订阅 → 上传文件（receive_sync）→ 验证 DB 状态 → 查询同步计划。
- 注册设备后验证 `db::get_device` 返回正确设备名
- 订阅后验证 `db::list_subscribers` 包含该设备
- 同步后验证 `db::get_global_file` 存储了正确的 size/hash
- 其他设备查询 sync_plan 可看到已同步文件

#### register_multiple_devices
注册 3 台设备（Alice-PC, Bob-Laptop, Carol-Desktop），验证 `list_devices` 返回全部 3 条记录，名称按插入顺序排列。

#### update_existing_file_via_sync
上传文件 v1 → 上传 v2（同一 name，更高版本）→ 验证 DB 中存储的是 v2 的数据（size=25, hash="hash-v2"）。验证 `UPSERT` 语义正确更新而非新增。

### 10.2：双客户端同步

#### two_client_sync_flow
Alice 和 Bob 分别注册、订阅同一文件夹：
1. Alice 上传 `report.pdf`（modified_by=Alice）
2. Bob 查询同步计划，可看到 Alice 的文件
3. Bob 上传 `notes.txt`（modified_by=Bob）
4. 验证文件夹包含 2 个文件

#### two_clients_upload_different_files
Alice 上传 `alice-file.txt`，Bob 上传 `bob-file.txt`。验证两个文件独立存储，互不干扰，订阅者列表包含两人。

### 10.3：冲突检测与仲裁

#### concurrent_modifications_create_conflict
模拟并发修改：
1. Alice 上传版本 `{Alice:1}`
2. Bob 上传版本 `{Bob:1}`（与 Alice 并发，version vector 互相不支配）
3. 服务器判定为 Conflict（仍返回 200，但标记冲突）
4. 验证 DB 采用 last-writer-wins：存储 Bob 的版本

#### reject_when_server_is_newer
模拟服务器版本更新：
1. 上传 v2 → 服务器存储 `{dev1:2}`
2. 尝试上传 v1 → 服务器版本支配 incoming 版本
3. 返回 409 Conflict，DB 仍保持 v2 的数据

#### deleted_files_excluded_from_sync_plan
模拟文件删除流程：
1. 上传文件（deleted=false）
2. 标记删除（deleted=true，version 递增）
3. 验证 DB 中 `deleted=true`
4. 验证同步计划过滤掉已删除文件（compute_sync_plan 通过 `!f.deleted` 过滤）

## 遇到的难点与解决方案

### 1. 集成测试模块位置选择

**问题**：最初尝试在 `tests/` 目录创建集成测试，但服务器模块（api/db/coordinator/auth）定义在 binary crate 内部，无法从 `tests/` 目录导入。

**解决**：将集成测试放在 `src/bin/server/integration_tests.rs`，通过 `#[cfg(test)] mod integration_tests;` 在 main.rs 中声明。测试可以直接 `use crate::api;` 访问所有 binary 内部模块。

### 2. 无法使用 axum Router 作为 tower Service（依赖问题）

**问题**：最初设计通过 axum Router + `tower::ServiceExt::oneshot()` 发送真实 HTTP 请求进行测试。这需要 `tower` 和 `http-body-util` crate。添加为 dev-dependencies 后，cargo index 更新极慢（TUNA 镜像延迟）。

**解决**：改为直接调用 handler 函数。将 handler 和请求类型的可见性提升为 `pub(crate)`，测试通过构造 `State`/`Json`/`Path`/`Query` 提取器直接调用 handler。通过 DB 查询验证副作用，而非解析 HTTP 响应体。这种方式：
- 无需额外依赖
- 更聚焦业务逻辑验证（DB 状态 > HTTP 响应格式）
- 测试更稳定（不受序列化/反序列化影响）

### 3. tokio::sync::MutexGuard 解引用

**问题**：`state.db.lock().await` 返回 `MutexGuard<'_, Connection>`，但 `&MutexGuard` 不会自动解引用为 `&Connection`。

**解决**：将 guard 绑定到局部变量 `let db = state.db.lock().await;`，然后传递 `&db`（Rust 的自动解引用会查找 `Deref<Target=Connection>`）。

## 测试覆盖

| 模块 | 测试数 | 覆盖内容 |
|------|--------|----------|
| integration_tests.rs | 9 | 完整生命周期、多设备注册、文件更新、双客户端同步、并发冲突、版本拒绝、删除过滤、健康检查 |

加上前序阶段：75 库测试 + 48 服务器单元测试 + 37 客户端测试 = 169 测试全通过。

## 待完成事项

- **客户端-服务器真实 TLS 连接集成**：当前集成测试绕过 TLS 层直接调用 handler。后续阶段需要端到端测试真实的 TLS 握手 + 文件传输。
- **文件监控 + 自动同步循环**：客户端的 watcher/syncer 模块目前仅在单元测试中验证。需要启动完整同步循环进行端到端验证。
- **死代码消除**：两个 binary 中共有约 27 个 dead_code 警告（工具函数已测试但未在 main 同步循环中调用）。这些将在后续阶段接入同步循环时自动消除。
