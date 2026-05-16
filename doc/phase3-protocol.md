# 阶段 3：协议层设计与实现

## 概述

阶段 3 实现了 PolySync 的通信协议层 —— 消息类型定义和二进制帧编解码。这是服务器与客户端之间所有通信的"语言"层，上层业务逻辑通过这层类型安全地构建和解析网络消息。

## 两种消息格式

| 类型 | 格式 | 使用场景 |
|---|---|---|
| **行消息** | JSON + `\n` | Hello、HelloOk、HelloErr、Ping、Pong |
| **帧消息** | `[4B meta_len][JSON][8B data_len][文件字节]` | Sync（文件同步数据传输） |

行消息适合简短的控制消息，帧消息适合携带二进制文件数据。

## 核心数据结构

### 1. Message 枚举 — 6 种消息

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum Message {
    #[serde(rename = "hello")]
    Hello { device_id: String, name: String, version: String },
    #[serde(rename = "hello_ok")]
    HelloOk { session: String, server_version: String },
    #[serde(rename = "hello_err")]
    HelloErr { reason: String },
    #[serde(rename = "sync")]
    Sync(SyncMeta),
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "pong")]
    Pong,
}
```

**关键设计：`#[serde(tag = "type")]`**

这是 serde 的"内部标签"（internal tagging）模式。serde 在序列化时自动添加 `"type"` 字段，反序列化时根据 `"type"` 值决定反序列化为哪个变体。序列化效果：

```json
{"type":"ping"}
{"type":"hello","device_id":"abc","name":"laptop","version":"0.1.0"}
{"type":"sync","folder":"Documents","name":"a.txt","size":1024,...}
```

**新手要点**：`#[serde(tag = "type")]` 在 JSON 协议设计中极为常用。它让枚举的每个变体在 JSON 中都有唯一的类型标识，接收方可以安全地反序列化为正确的 Rust 类型。相比"外部标签"（`{"hello": {...}}`）或"无标签"（需要额外判断），内部标签最简洁且最广泛使用。

### 2. SyncMeta — 同步消息元数据

```rust
pub struct SyncMeta {
    pub folder: String,
    pub name: String,
    pub size: u64,
    pub hash: String,
    pub mtime: i64,
    pub version: VersionVector,
    pub modified_by: ShortID,
    pub deleted: bool,
}
```

与模型层的 FileInfo 类似，但专为网络传输设计。`modified_by` 使用 `ShortID` 类型（自动 hex 序列化），`version` 使用 `VersionVector` 类型（序列化为 JSON 对象）。

### 3. 帧格式

```
┌────── 4 字节 ─────┬──── meta_len 字节 ────┬────── 8 字节 ─────┬── data_len 字节 ──┐
│ meta_len (u32 BE) │  JSON 元数据 (UTF-8)  │ data_len (u64 BE) │  文件原始字节      │
└───────────────────┴──────────────────────┴────────────────────┴───────────────────┘
```

**为什么前置长度**：TCP 是字节流，没有消息边界。接收端必须知道"这一帧从哪里开始，到哪里结束"。前置长度是最简单高效的帧界定（framing）方式。

**为什么大端序**：网络字节序的惯例。大端序（big-endian）是 TCP/IP 协议栈的标准字节序。

## 核心算法

### 写帧

```rust
pub fn write_sync_frame<W: io::Write>(
    writer: &mut W, meta: &SyncMeta, data: &[u8],
) -> Result<(), ProtocolError> {
    let msg = Message::Sync(meta.clone());
    let json_bytes = serde_json::to_vec(&msg)?;
    writer.write_all(&(json_bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&json_bytes)?;
    writer.write_all(&(data.len() as u64).to_be_bytes())?;
    writer.write_all(data)?;
    writer.flush()?;
    Ok(())
}
```

**为什么需要 clone**：`meta` 是借用引用，serde 序列化需要所有权。文件元数据通常只有几百字节，clone 开销可忽略。

### 读帧

```rust
pub fn read_sync_frame<R: io::Read>(
    reader: &mut R,
) -> Result<(SyncMeta, Vec<u8>), ProtocolError> {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf)?;
    let meta_len = u32::from_be_bytes(buf) as usize;

    let mut json_bytes = vec![0u8; meta_len];
    reader.read_exact(&mut json_bytes)?;
    let msg: Message = serde_json::from_slice(&json_bytes)?;
    let meta = match msg {
        Message::Sync(m) => m,
        _ => return Err(ProtocolError::InvalidFrame("expected sync".into())),
    };

    let mut buf = [0u8; 8];
    reader.read_exact(&mut buf)?;
    let data_len = u64::from_be_bytes(buf) as usize;

    let mut data = vec![0u8; data_len];
    reader.read_exact(&mut data)?;
    Ok((meta, data))
}
```

**为什么先分配再读取**：`vec![0u8; N]` 一次性分配好空间再 `read_exact` 填充，避免 `read_to_end` 带来的多次扩容。

### 行消息

```rust
pub fn write_line<W: io::Write>(writer: &mut W, msg: &Message) -> Result<(), ProtocolError> {
    let mut json = serde_json::to_vec(msg)?;
    json.push(b'\n');
    writer.write_all(&json)?;
    writer.flush()?;
    Ok(())
}

pub fn read_line<R: io::BufRead>(reader: &mut R) -> Result<Message, ProtocolError> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if line.trim().is_empty() {
        return Err(ProtocolError::InvalidFrame("empty message".into()));
    }
    Ok(serde_json::from_str(line.trim())?)
}
```

行消息依赖 `BufRead::read_line()`，标准库的缓冲读取按行分割消息。

## 遇到的难点及解决方案

### 难点 1：SyncMeta 序列化时缺少 `"type":"sync"` 标签

**问题**：SyncMeta 自身的 serde 序列化不包含 `"type":"sync"`，但协议要求帧中 JSON 以 `{"type":"sync",...}` 开头。

**解决方案**：在帧写入函数中，将 SyncMeta 包装为 `Message::Sync(meta.clone())` 再序列化。Message 枚举的 `#[serde(tag = "type")]` 自动处理标签，无需在 SyncMeta 中添加冗余字段。

### 难点 2：泛型参数的 trait 边界选择

**决策**：
- 写函数：`W: io::Write` — 任何可写入的目标都满足（`Vec<u8>`、`TcpStream`、`File`）
- 帧读函数：`R: io::Read` — `read_exact` 只需要 `Read` trait
- 行读函数：`R: io::BufRead` — `read_line` 需要缓冲，强制调用方提供 `BufReader`

这个选择让测试中可以使用 `Cursor<Vec<u8>>` 模拟网络流，生产环境中使用 `BufReader<TcpStream>`。

### 难点 3：错误类型设计

**问题**：协议层可能产生 I/O 错误和 JSON 解析错误，如何统一处理？

**解决方案**：使用 `thiserror` 定义 `ProtocolError` 枚举，通过 `#[from]` 属性自动从 `io::Error` 和 `serde_json::Error` 转换。业务代码只需处理 `ProtocolError` 一种错误类型：

```rust
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid frame: {0}")]
    InvalidFrame(String),
}
```

## 测试策略

本阶段 18 个测试，覆盖所有消息类型和帧编解码：

| 分组 | 测试数 | 覆盖内容 |
|---|---|---|
| Message 序列化 | 6 | 6 种消息 JSON 往返 |
| SyncMeta 格式 | 2 | 正常 + deleted=true 验证 |
| FrameWriter | 2 | 正常帧 + 零数据帧字节布局 |
| FrameReader | 4 | 往返、空数据、截断 meta_len、截断 JSON |
| Line 消息 | 4 | Hello 往返、Ping/Pong 往返、空行拒绝、尾部换行 |

## 模块在系统中的位置

```
protocol (本阶段)
  ↑ 被使用
  ├── server  — 接收/发送消息
  └── client  — 接收/发送消息
  ↓ 使用
  model (阶段 2) — VersionVector, ShortID
```

## 参考资料

- [serde enum representations](https://serde.rs/enum-representations.html)：枚举序列化的四种模式详解
- [TCP Message Framing](https://blog.stephencleary.com/2009/04/message-framing.html)：TCP 帧界定的经典文章
