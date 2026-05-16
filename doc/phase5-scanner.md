# 阶段 5：文件扫描器

## 概述

阶段 5 实现了文件系统扫描层：SHA-256 哈希、目录遍历、基于 mtime 快照的变更检测。这是同步引擎感知"哪些文件发生了改变"的基础模块。

## 核心数据结构

```rust
pub struct ScannedFile {
    pub path: PathBuf,    // 相对于文件夹根的路径
    pub size: u64,
    pub mtime: i64,       // Unix 秒级时间戳
}

pub struct FileChanges {
    pub added: Vec<ScannedFile>,
    pub modified: Vec<ScannedFile>,
    pub deleted: Vec<PathBuf>,
}
```

## 三个核心功能

### 1. SHA-256 哈希（hash_file）

```rust
pub fn hash_file(path: impl AsRef<Path>) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = io::Read::read(&mut file, &mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
```

**设计要点**：8KB 分块读取，避免大文件一次性读入内存。返回 hex 字符串便于日志和 JSON 序列化。

### 2. 目录扫描（scan_folder）

使用 `walkdir` crate 遍历目录树：
- `follow_links(false)` — 防止循环链接
- `filter_entry(|e| e.depth() == 0 || !is_hidden(e))` — 过滤隐藏文件但保留根目录
- 结果按路径排序，保证每次扫描的一致性

### 3. 变更检测（detect_changes）

```rust
pub fn detect_changes(
    previous: &HashMap<PathBuf, MtimeEntry>,
    current: &[ScannedFile],
) -> FileChanges
```

**算法**：先构建当前文件的 `HashMap<&PathBuf, &ScannedFile>` 索引，然后 O(n+m) 完成变更检测：
- 新增：文件在当前列表中但不在 previous 中
- 修改：文件在两者中但 mtime 或 size 改变
- 删除：文件在 previous 中但不在当前列表中

**为什么 mtime 和 size 同时比较**：文件可能被 `cp -p` 替换为相同时间戳但不同内容的文件。size 不同时必然内容不同，可避免昂贵的 SHA-256 重算。

## 遇到的难点

### 难点：tempfile 临时目录被误过滤

**现象**：所有扫描测试返回空结果（`left: []`）。

**原因**：`tempfile::tempdir()` 创建的路径如 `/tmp/.tmpXXXXXX`，名称以 `.` 开头。`is_hidden` 过滤器将根目录也排除了，导致整个树被跳过。

**修复**：

```rust
.filter_entry(|e| e.depth() == 0 || !is_hidden(e))
```

`e.depth() == 0` 确保根目录始终被包含。

**教训**：文件系统扫描的过滤器必须处理根目录这一特殊边界。测试中使用临时目录时更需注意。

## 测试策略

11 个测试覆盖：已知内容哈希、空文件、文件不存在、空目录、嵌套目录、隐藏文件过滤、mtime 记录、新增/修改/删除检测、未变文件正确忽略。

## 模块位置

```
scanner (本阶段)
  ↑ client/syncer.rs — 扫描、检测变更、计算 hash
  ↓ 依赖：sha2, walkdir, hex
```
