# 阶段 7：文件版本化

## 概述

阶段 7 实现了文件版本归档功能。当远程同步覆盖本地文件时，旧版本被复制到 `.stversions/` 目录并以时间戳命名。同时按配置的保留数量（默认 5）自动清理过期版本。

## 版本文件命名

```
.stversions/
├── report.txt~20260514T143052.123.v
├── report.txt~20260513T091500.456.v
└── notes.md~20260514T080000.789.v
```

格式：`{原始文件名}~{YYYYMMDDThhmmss}.{毫秒}.v`

时间戳格式设计为 `YYYYMMDDThhmmss`（14 位数字），使得文件名字典序 = 时间序。

## 核心实现

### 时间戳格式化

```rust
fn format_timestamp(ts: i64) -> String {
    let days = ts / 86400;
    let (year, month, day) = days_to_ymd(days);
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}", year, month, day, hours, minutes, seconds)
}
```

**为什么不用 chrono**：避免额外依赖。Unix 时间戳到公历日期的转换通过纯算术实现（Howard Hinnant 算法），约 10 行代码完成 O(1) 转换。

### 公历日期转换（days_to_ymd）

算法以 400 年为一个周期（146,097 天），避免逐月逐年的循环：

```rust
fn days_to_ymd(mut days: i64) -> (i64, u32, u32) {
    days += 719_468;  // 1970-01-01 → 0001-01-01
    let era = days / 146_097;          // 400 年周期
    let doe = days - era * 146_097;    // 周期内天数
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    // ... 从 mp 计算 month 和 day
}
```

### 归档操作

```rust
pub fn archive_version(
    file_path: &Path, stversions_dir: &Path, keep: u32,
) -> io::Result<PathBuf> {
    std::fs::create_dir_all(stversions_dir)?;
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let secs = (nanos / 1_000_000_000) as i64;
    let ms = ((nanos % 1_000_000_000) / 1_000_000) as u32;
    let archive_path = version_path(name, stversions_dir, secs, ms);
    std::fs::copy(file_path, &archive_path)?;
    prune_versions(name, stversions_dir, keep)?;
    Ok(archive_path)
}
```

### 版本清理

```rust
fn prune_versions(original_name: &str, stversions_dir: &Path, keep: u32) {
    // 收集匹配 "{name}~" 前缀的版本文件
    // 按文件名排序（时间戳格式天然支持字典序 = 时间序）
    versions.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    // 删除超出 keep 的旧版本
}
```

**为什么按文件名而非 mtime 排序**：文件系统 mtime 精度因文件系统而异（ext4 默认 1 秒）。测试中即使加了 `sleep(10ms)`，所有归档文件的 mtime 仍可能相同。文件名已包含精确时间戳，排序可靠且确定。

## 遇到的难点

### 难点 1：测试中版本数不符（1 ≠ 3）

**原因**：同一秒内 4 次 `archive_version` 调用产生相同的秒级时间戳 → 相同文件名 → 文件被覆盖而非新增。

**修复**：将时间戳精度从秒提升到毫秒，格式改为 `~YYYYMMDDThhmmss.iii.v`。同一进程内纳秒必然不同，毫秒级可保证唯一性。

### 难点 2：mtime 排序不可靠

**原因**：文件系统 mtime 分辨率限制（ext4 默认 1 秒，FAT32 为 2 秒），即使加 `sleep(10ms)` 也不保证 mtime 不同。

**修复**：改为按文件名字符串排序。时间戳格式 `YYYYMMDDThhmmss` 保证字典序 = 时间序。

## 测试策略

5 个测试：路径格式、父目录正确、基本归档、自动清理旧版本、文件不存在时的错误处理。

## 模块位置

```
versioner (本阶段)
  ↑ client/syncer.rs — 覆盖本地文件前调用 archive_version
  ↓ 无依赖（仅标准库）
```
