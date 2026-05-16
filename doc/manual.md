# PolySync 使用手册

## 1. 简介

PolySync 是一款局域网文件同步工具，采用 Rust 编写。它允许你在多台设备之间自动同步文件夹内容，无需中心化云服务——你只需在内网中运行一个轻量级协调服务器，各客户端即可通过 CLI 命令完成扫描、同步与状态查看。

**核心特性**：
- **局域网优先**：数据在本地网络传输，无需互联网连接
- **多设备协同**：支持任意数量设备同时同步同一文件夹
- **冲突仲裁**：基于版本向量的 4 级冲突检测（Accept / Reject / Conflict）
- **文件版本管理**：自动归档旧版本到 `.stversions/` 目录
- **灵活忽略规则**：通过 `.stignore` 文件排除编译产物、临时文件等
- **TLS 双向认证**：客户端与服务器之间通过 X.509 证书加密通信
- **CLI 优先**：客户端通过子命令（`scan` / `sync` / `status` / `watch`）操作，无需常驻守护进程

## 2. 快速开始

### 2.1 编译

```bash
git clone <repo>
cd rync
cargo build --release
```

编译产物位于 `target/release/`：
- `polysync-server` — 同步协调服务器
- `polysync-client` — 客户端 CLI 工具

### 2.2 启动服务器

在作为协调节点的机器上：

```bash
./target/release/polysync-server \
    --listen 0.0.0.0:22000 \
    --db-path server.db
```

服务器启动后自动生成 CA 证书（`ca.crt` 和 `ca.key`），后续客户端需要使用此 CA 证书进行 TLS 双向认证。

### 2.3 客户端 CLI 概览

客户端提供四个子命令：

| 子命令 | 说明 |
|--------|------|
| `scan` | 扫描目录变更（只读，不修改本地状态） |
| `sync` | 连接服务器执行同步（上传 + 下载） |
| `status` | 查看本地数据库中的同步状态 |
| `watch` | 持续监控目录变更并实时同步 |

**设备 ID 说明**：设备 ID 是 16 字符的小写十六进制字符串，用于在版本向量中唯一标识每台设备。建议从 `/dev/urandom` 生成：

```bash
head -c8 /dev/urandom | xxd -p
```

## 3. 命令行参考

### 3.1 polysync-server

```
polysync-server [OPTIONS]
```

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `--listen` | `0.0.0.0:22000` | 监听地址 |
| `--db-path` | `server.db` | SQLite 数据库文件路径 |
| `--ca-cert` | `ca.crt` | CA 证书 PEM 文件（不存在则自动生成） |
| `--ca-key` | `ca.key` | CA 私钥 PEM 文件（不存在则自动生成） |

首次运行时 CA 证书和私钥自动生成。后续运行复用已有证书，确保已注册设备无需重新认证。

### 3.2 polysync-client scan

扫描指定目录，检测自上次同步以来的文件变更（新增 / 修改 / 删除），输出文件路径、大小、SHA-256 哈希、修改时间。只读操作，不修改数据库或文件系统。

```
polysync-client scan --folder <LABEL:PATH>... [OPTIONS]
```

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `--folder` | **必填，可重复** | 扫描目录，格式 `标签:路径` |
| `--db-path` | `client.db` | SQLite 数据库文件路径 |
| `--json` | 否 | 输出 JSON 格式（默认人类可读） |

**示例**：

```bash
# 人类可读输出
polysync-client scan --folder docs:/home/alice/Documents

# JSON 输出（适合脚本处理）
polysync-client scan --folder docs:/home/alice/Documents --json

# 同时扫描多个目录
polysync-client scan --folder docs:/home/alice/Documents --folder pics:/home/alice/Pictures
```

### 3.3 polysync-client sync

连接服务器，上传本地变更并接收远端变更。支持冲突策略配置和 dry-run 预览模式。

```
polysync-client sync --folder <LABEL:PATH>... --device-id <ID> --server <ADDR> [OPTIONS]
```

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `--folder` | **必填，可重复** | 同步目录，格式 `标签:路径` |
| `--device-id` | **必填** | 设备 ID（16 字符十六进制） |
| `--server` | **必填** | 服务器地址（`host:port`） |
| `--db-path` | `client.db` | SQLite 数据库文件路径 |
| `--cert-path` | **必填** | 设备证书 PEM 文件路径 |
| `--key-path` | **必填** | 设备私钥 PEM 文件路径 |
| `--ca-cert-path` | **必填** | CA 证书 PEM 文件路径 |
| `--conflict-strategy` | `latest` | 冲突策略：`latest` / `local` / `remote` |
| `--dry-run` | 否 | 仅显示将要同步的内容，不实际执行 |

**示例**：

```bash
# 标准同步
polysync-client sync \
    --folder docs:/home/alice/Documents \
    --device-id a1b2c3d4e5f6a7b8 \
    --server 192.168.1.100:22000 \
    --cert-path device.crt \
    --key-path device.key \
    --ca-cert-path ca.crt

# Dry-run 预览
polysync-client sync \
    --folder docs:/home/alice/Documents \
    --device-id a1b2c3d4e5f6a7b8 \
    --server 192.168.1.100:22000 \
    --cert-path device.crt \
    --key-path device.key \
    --ca-cert-path ca.crt \
    --dry-run

# 使用自动冲突策略（始终保留本地版本）
polysync-client sync \
    --folder docs:/home/alice/Documents \
    --device-id a1b2c3d4e5f6a7b8 \
    --server 192.168.1.100:22000 \
    --cert-path device.crt \
    --key-path device.key \
    --ca-cert-path ca.crt \
    --conflict-strategy local
```

### 3.4 polysync-client status

查看本地数据库中已跟踪的文件列表及同步状态。

```
polysync-client status --folder <LABEL:PATH>... [OPTIONS]
```

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `--folder` | **必填，可重复** | 查看目录，格式 `标签:路径` |
| `--db-path` | `client.db` | SQLite 数据库文件路径 |
| `--json` | 否 | 输出 JSON 格式（默认人类可读） |

**示例**：

```bash
polysync-client status --folder docs:/home/alice/Documents
polysync-client status --folder docs:/home/alice/Documents --json
```

### 3.5 polysync-client watch

持续监控目录的文件系统事件（inotify），检测变更并实时同步到服务器。按 `Ctrl+C` 退出。

```
polysync-client watch --folder <LABEL:PATH>... --device-id <ID> --server <ADDR> [OPTIONS]
```

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `--folder` | **必填，可重复** | 监控目录，格式 `标签:路径` |
| `--device-id` | **必填** | 设备 ID（16 字符十六进制） |
| `--server` | **必填** | 服务器地址（`host:port`） |
| `--db-path` | `client.db` | SQLite 数据库文件路径 |
| `--cert-path` | **必填** | 设备证书 PEM 文件路径 |
| `--key-path` | **必填** | 设备私钥 PEM 文件路径 |
| `--ca-cert-path` | **必填** | CA 证书 PEM 文件路径 |

**示例**：

```bash
polysync-client watch \
    --folder docs:/home/alice/Documents \
    --device-id a1b2c3d4e5f6a7b8 \
    --server 192.168.1.100:22000 \
    --cert-path device.crt \
    --key-path device.key \
    --ca-cert-path ca.crt
```

**注意**：`watch` 子命令当前为基础实现，仅检测并记录文件变更事件。完整的自动同步功能将在后续版本完善。

## 4. 冲突处理

### 4.1 版本向量与仲裁

每个文件的版本由**版本向量**（Version Vector）追踪：

```json
{
    "counters": {
        "0000000000000001": 3,
        "0000000000000002": 5
    }
}
```

表示设备 `0001` 修改了 3 次，设备 `0002` 修改了 5 次。

当新版本到达时，进行 4 级仲裁：

| 关系 | 判定 | 行为 |
|------|------|------|
| Dominates（支配） | Accepted | 新版本更新，覆盖旧版本 |
| Equal（相等） | Accepted | 内容相同，写入以保持一致性 |
| Dominated（被支配） | Rejected | 本地版本更新，拒绝远端旧版本 |
| Concurrent（并发） | Conflict | 两个设备同时修改，触发冲突处理 |

### 4.2 冲突策略（--conflict-strategy）

`sync` 子命令支持 `--conflict-strategy` 参数，决定并发冲突时的处理方式：

| 策略 | 行为 |
|------|------|
| `latest`（默认） | 接受远端版本（mtime 较新的优先） |
| `local` | 始终保留本地版本，拒绝远端变更 |
| `remote` | 始终接受远端版本，覆盖本地 |

**交互模式**：当未指定策略或指定了未知值时，遇到冲突会通过标准输入/输出提示用户选择：

```
CONFLICT: report.pdf (local vs remote from 0000000000000002)
  Choose: (l)ocal / (r)emote / (s)kip
```

输入 `l` 保留本地，`r` 接受远端，`s` 跳过。

## 5. 忽略规则（.stignore）

在每个同步文件夹的**根目录**创建 `.stignore` 文件，用于排除不需要同步的内容。

### 5.1 语法

| 规则 | 说明 |
|------|------|
| `# 注释` | 以 `#` 开头的行为注释 |
| `// 注释` | 行尾注释 |
| `!pattern` | 否定模式（重新包含被之前规则排除的文件） |
| 空行 | 跳过 |

### 5.2 通配符

| 通配符 | 语义 | 示例 |
|--------|------|------|
| `*` | 匹配除 `/` 外的任意字符 | `*.tmp` 匹配 `a.tmp` 但不匹配 `dir/a.tmp` |
| `**` | 匹配包括 `/` 在内的任意字符 | `**/*.tmp` 匹配任意深度的 `.tmp` 文件 |
| `?` | 匹配除 `/` 外的单个字符 | `file?.txt` 匹配 `file1.txt` 但不匹配 `file10.txt` |

### 5.3 示例

```
# 编译产物
**/target/
**/node_modules/
*.o
*.class

# 临时文件
*~
*.swp
*.tmp

# IDE 文件
.idea/
.vscode/
*.iml

# 系统文件
.DS_Store
Thumbs.db

# 版本历史（自动忽略）
.stversions/
```

**规则优先级**：后面的规则覆盖前面的规则。`!` 否定模式可重新包含被排除的文件：

```
*.tmp           # 排除所有 .tmp 文件
!important.tmp  # 但保留 important.tmp
```

## 6. 同步工作流

### 6.1 架构概览

```
┌──────────────┐     TLS      ┌──────────────┐     TLS      ┌──────────────┐
│  Client A    │◄────────────►│   Server     │◄────────────►│  Client B    │
│ (Alice-PC)   │              │ (协调节点)    │              │ (Bob-Laptop) │
└──────────────┘              └──────────────┘              └──────────────┘
      │                             │                             │
      │ CLI scan/sync/status        │ 全局文件索引 + 订阅管理       │ CLI scan/sync/status
      │ 本地 SQLite DB              │ 版本向量仲裁                  │ 本地 SQLite DB
      │ .stversions/ 版本归档       │                             │ .stversions/ 版本归档
      └─────────────────────────────┴─────────────────────────────┘
```

### 6.2 同步流程

1. **设备注册**：客户端首次 `sync` 时通过 Hello 握手向服务器注册设备
2. **变更检测**：`scan` 子命令或 `sync` 子命令对比本地文件系统与 SQLite 数据库中的记录，检测新增 / 修改 / 删除
3. **上传同步**：`sync` 发现变更后，计算文件 SHA-256 哈希，递增版本向量，构建同步负载发送至服务器
4. **服务器仲裁**：服务器比较 incoming 版本与当前服务器版本，决定 Accept / Reject / Conflict
5. **下发同步**：服务器将其他设备的变更推送给客户端，客户端应用到本地
6. **版本归档**：应用远端变更前，将当前版本归档到 `.stversions/` 目录

### 6.3 文件版本管理

每次接收远端变更时，客户端会将当前文件归档：

```
~/Documents/
├── report.pdf                  ← 当前版本
└── .stversions/
    └── report.pdf~20260514-143022  ← 归档的历史版本
```

归档文件命名格式：`<原文件名>~<时间戳>`。

## 7. 目录结构

```
同步文件夹/
├── .stignore              ← 忽略规则
├── .stversions/           ← 历史版本归档
│   ├── file.txt~20260514-120000
│   └── file.txt~20260513-090000
├── file.txt               ← 当前文件
└── sub/
    └── deep/
        └── nested.txt      ← 支持任意深度嵌套
```

- **隐藏文件/目录**（`.` 开头）和 `.stignore` 本身默认不参与同步
- `.stversions/` 目录自动被忽略
- 客户端数据库 `client.db` 建议放在同步目录之外

## 8. 操作场景

### 8.1 扫描目录变更（只读）

查看自上次同步以来的变更，不连接服务器：

```bash
polysync-client scan --folder docs:/home/alice/Documents
```

输出示例：

```
Folder: docs (/home/alice/Documents)
  + report.pdf  (102400 bytes, a1b2c3d4e5f6...)
  ~ notes.txt  (2048 bytes, f6e5d4c3b2a1...)
  - old_draft.txt  (0 bytes, )
  Total: 3 files, 104448 bytes
```

符号说明：`+` 新增、`~` 修改、`-` 删除。

### 8.2 两台设备同步一个文件夹

**服务器**（IP: 192.168.1.100）：
```bash
polysync-server --listen 0.0.0.0:22000
```

**Alice 的电脑**（device-id: aaaaaaaaaaaaaaaa）：
```bash
polysync-client sync \
    --folder shared:/home/alice/Shared \
    --device-id aaaaaaaaaaaaaaaa \
    --server 192.168.1.100:22000 \
    --cert-path alice.crt \
    --key-path alice.key \
    --ca-cert-path ca.crt
```

**Bob 的电脑**（device-id: bbbbbbbbbbbbbbbb）：
```bash
polysync-client sync \
    --folder shared:/home/bob/Shared \
    --device-id bbbbbbbbbbbbbbbb \
    --server 192.168.1.100:22000 \
    --cert-path bob.crt \
    --key-path bob.key \
    --ca-cert-path ca.crt
```

### 8.3 预览同步变更（dry-run）

在实际同步前预览将要上传/下载的内容：

```bash
polysync-client sync \
    --folder docs:/home/alice/Documents \
    --device-id aaaaaaaaaaaaaaaa \
    --server 192.168.1.100:22000 \
    --cert-path device.crt \
    --key-path device.key \
    --ca-cert-path ca.crt \
    --dry-run
```

### 8.4 查看同步状态

```bash
polysync-client status --folder docs:/home/alice/Documents
```

输出示例：

```
Folder: docs (/home/alice/Documents)
  Tracked files: 142
    report.pdf  (102400 bytes, mtime=1715700000)
    notes.txt  (2048 bytes, mtime=1715690000)
```

### 8.5 添加新设备到已有同步组

新设备使用自己的 `--device-id` 和相同的 `--server` 执行 `sync` 即可。服务器自动将新设备纳入同步组。

### 8.6 批量自动同步（脚本集成）

```bash
#!/bin/bash
# sync-all.sh — 定时同步所有目录

set -e

SYNC_DIRS=(
    "docs:/home/alice/Documents"
    "pics:/home/alice/Pictures"
    "code:/home/alice/Projects"
)

for dir in "${SYNC_DIRS[@]}"; do
    polysync-client sync \
        --folder "$dir" \
        --device-id aaaaaaaaaaaaaaaa \
        --server 192.168.1.100:22000 \
        --cert-path /etc/polysync/device.crt \
        --key-path /etc/polysync/device.key \
        --ca-cert-path /etc/polysync/ca.crt \
        --conflict-strategy latest
done
```

配合 cron 可实现定时自动同步。

## 9. 故障排除

### 9.1 端口被占用

```
Error: failed to bind: Address already in use (os error 98)
```

**解决**：使用 `--listen` 更换端口，或终止占用端口的进程：
```bash
ss -tlnp | grep 22000
```

### 9.2 数据库被锁定

```
Error: database is locked
```

**解决**：确保没有其他 `polysync-server` 或 `polysync-client` 实例正在使用同一数据库文件。SQLite WAL 模式允许并发读但写操作需要独占。

### 9.3 TLS 握手失败

```
Error: TLS handshake failed: InvalidCertificate(UnknownIssuer)
```

**解决**：
- 确保客户端使用的证书是由服务器的 CA 签发的
- 确保 CA 证书文件在首次启动时已生成
- 删除 `ca.crt` 和 `ca.key` 重新生成（**注意**：这会使所有已注册设备失效）

### 9.4 设备 ID 格式错误

```
Error: invalid device ID (must be 16 hex chars): ...
```

**解决**：设备 ID 必须恰好是 16 个十六进制字符（0-9, a-f）。示例：`a1b2c3d4e5f6a7b8`。

生成正确的设备 ID：
```bash
head -c8 /dev/urandom | xxd -p
```

### 9.5 文件未同步

排查步骤：
1. 检查文件是否被 `.stignore` 忽略
2. 检查文件是否为隐藏文件（`.` 开头）
3. 确认服务器可访问：`curl -k https://<server>:22000/health`
4. 确认设备证书有效且由服务器 CA 签发
5. 检查客户端日志（设置 `RUST_LOG=debug`）

### 9.6 版本向量解析错误

```
Error: invalid version_json: ...
```

**解决**：版本向量的正确格式为：
```json
{"counters":{"0000000000000001":1}}
```
确保 JSON 键名是 `counters`（复数），值是一个 `{device_id: counter}` 对象。

## 10. 日志

设置环境变量控制日志级别：

```bash
RUST_LOG=info polysync-client scan --folder docs:/path
RUST_LOG=debug polysync-client sync --folder docs:/path ...
RUST_LOG=trace polysync-server --listen 0.0.0.0:22000
```

日志级别（由低到高）：`trace`, `debug`, `info`, `warn`, `error`。

## 11. 限制与注意事项

- **文件大小**：当前无硬性上限，但大文件同步会阻塞其他操作。建议单个文件不超过 100 MB
- **并发写入**：PolySync 不能替代分布式文件系统。两个设备同时修改同一文件将产生冲突
- **网络依赖**：`sync` 子命令需要服务器在线；`scan` 和 `status` 可离线使用
- **不支持软链接**：软链接会被跳过，不会同步
- **不支持文件权限和扩展属性**：仅同步文件内容和修改时间
- **路径遍历保护**：接收远端同步时，会校验文件路径不包含 `..` 且在同步目录内，拒绝路径遍历攻击
- **SQLite 限制**：单服务器实例适合 2-20 台设备的中小规模使用
