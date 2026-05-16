# 阶段 6：忽略模式

## 概述

阶段 6 实现了 `.stignore` 文件的解析和 glob 模式匹配，允许用户排除不需要同步的文件（编译产物、临时文件、node_modules 等）。

## 核心数据结构

```rust
struct Pattern {
    raw: String,      // 不含 ! 前缀的原始模式
    negated: bool,    // 是否为否定模式
}

pub struct IgnorePatterns {
    patterns: Vec<Pattern>,
}
```

`Pattern` 为内部类型，外部通过 `IgnorePatterns::parse()` 和 `is_ignored()` 交互。

## 解析逻辑

```rust
pub fn parse(content: &str) -> Self {
    for line in content.lines() {
        let line = match line.find("//") {
            Some(pos) => &line[..pos],   // 去除行尾注释
            None => line,
        };
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;                    // 跳过空行和注释行
        }
        patterns.push(Pattern::new(line.to_string()));
    }
}
```

解析规则：`#` → 注释行，`//` → 行尾注释，`!` → 否定模式，空行 → 跳过。

## Glob 匹配算法（递归实现）

支持的语法：

| 通配符 | 语义 |
|---|---|
| `*` | 匹配除 `/` 外的任意字符序列 |
| `**` | 匹配包括 `/` 在内的任意字符序列 |
| `?` | 匹配除 `/` 外的单个字符 |

```rust
fn glob_match_rec(pat: &[u8], text: &[u8]) -> bool {
    match pat[0] {
        b'*' => {
            if pat.len() > 1 && pat[1] == b'*' {
                // **: 匹配任意路径，在每个后缀位置尝试匹配
                return (0..=text.len()).any(|i| glob_match_rec(&pat[2..], &text[i..]));
            }
            // *: 不跨 /，在每个前缀尝试
            for i in 0..=text.len() {
                if i > 0 && text[i - 1] == b'/' { break; }
                if glob_match_rec(&pat[1..], &text[i..]) { return true; }
            }
            false
        }
        b'?' => !text.is_empty() && text[0] != b'/' && glob_match_rec(&pat[1..], &text[1..]),
        ch => !text.is_empty() && text[0] == ch && glob_match_rec(&pat[1..], &text[1..]),
    }
}
```

**为什么用递归而非迭代**：最初的迭代实现（带回溯指针的 while 循环）在 `*` 与 `/` 边界处理上存在逻辑漏洞——`*` 可以跨 `/` 匹配，且特定模式会导致无限循环（测试卡住超 60 秒）。递归版本每个通配符分支独立，`*` 的 for 循环显式检查 `text[i-1] != '/'`，语义一目了然。

### 否定与覆盖

```rust
pub fn is_ignored(&self, path: &str) -> bool {
    let mut ignored = false;
    for p in &self.patterns {
        if p.matches_path(path) {
            ignored = !p.negated;
        }
    }
    ignored
}
```

模式按顺序处理，后面的覆盖前面的（gitignore 风格）。`*.tmp` + `!important.tmp` → `important.tmp` 不被忽略。

## 遇到的难点：Glob `*` 不跨 `/` 的正确实现

迭代版本的回溯逻辑将 `*` 的"不跨 `/`"约束与其他匹配逻辑混在一起处理。`glob_match("*.txt", "sub/file.txt")` 时 `*` 匹配到了 `sub/` 并跨过 `/`。

**根本原因**：迭代回溯的状态机只记录"从哪里开始重试"，不记录通配符类型，无法区分 `*`（不跨 `/`）和 `**`（可跨 `/`）。

**解决**：递归版本用 `for i in 0..=text.len()` + `if text[i-1] == '/' { break; }` 显式控制边界。每个通配符类型有独立分支，不共享状态。

**教训**：对于多约束交互的模式匹配，递归通常比迭代更可靠。迭代的优化（避免函数调用开销）在此场景不值得——路径长度通常 < 256 字符。

## 测试策略

12 个测试：Glob 引擎 5 个（`*`、`**`、`?`、`*` 不跨 `/`、精确匹配），解析与匹配 7 个（注释、行尾注释、空行、否定、覆盖、`**` 实战、空模式）。

## 模块位置

```
ignore (本阶段)
  ↑ scanner — 扫描时过滤文件
  ↓ 无依赖
```
