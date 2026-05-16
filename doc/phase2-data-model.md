# 阶段 2：数据模型设计与实现

## 概述

阶段 2 实现了 PolySync 同步系统的核心数据模型层。该层定义了系统中流通的所有基础类型——设备标识、版本向量、版本关系以及文件元数据。它是后续协议层、存储层、同步逻辑的共同语言。

**原则**：使用 Rust 的类型系统将非法状态变得不可表示（make illegal states unrepresentable），在编译期消除尽可能多的错误。

## 核心数据结构

### 1. ShortID —— 设备短标识

```rust
pub struct ShortID(u64);
```

ShortID 是设备完整标识（DeviceID，即 X.509 证书的 SHA-256 哈希）的前 8 字节，用于协议消息中的高效传输和版本向量中的紧凑存储。

**设计决策**：

- **Newtype 模式**：不使用裸 `u64`，而是包装为 `ShortID(u64)`。编译器会阻止将 `u64` 和 `ShortID` 混用，例如无法将设备 ID 传递给接受普通整数的函数。
- **Hex 编码**：`Display` 输出固定 16 字符小写十六进制（如 `000000000000abcd`），保证日志和 JSON 中的可读性。`FromStr` 接受相同格式，提供双向转换。
- **自定义序列化**：ShortID 在 JSON 中序列化为十六进制字符串而非数字。这避免了 JSON 数字精度问题（JavaScript 中 `Number` 无法精确表示 64 位整数），同时提高了可调试性。

**Trait 实现清单**：

| Trait | 用途 |
|---|---|
| `Debug`, `Clone`, `Copy` | 基础工具 trait |
| `PartialEq`, `Eq`, `Hash` | 用作 `HashMap` 的键 |
| `Display` / `FromStr` | 人类可读的 hex 编解码 |
| `Serialize` / `Deserialize` | JSON 协议编解码 |

**新手要点**：

Newtype 模式是 Rust 最常用的轻量级抽象之一。它编译后产生与裸 `u64` 完全相同的机器码（零成本抽象），但在类型层面提供了隔离。如果函数签名是 `fn get_user(id: u64)`，编译器不会阻止你传入 `device_id`。有了 newtype，这类错误在编译期就能被捕获。

### 2. VersionVector —— 版本向量

```rust
pub struct VersionVector {
    counters: HashMap<ShortID, u64>,
}
```

版本向量是多设备并发修改的追踪工具。每个设备（通过 ShortID 标识）在每个文件上维护一个单调递增的计数器。当设备修改文件时，它递增自己对应的计数器。

**核心操作**：

| 方法 | 功能 |
|---|---|
| `increment(device)` | 将 device 对应的计数器 +1 |
| `get(device)` | 查询计数器的值（未知设备返回 0） |
| `relation(other)` | 比较两个版本向量的关系（4 级仲裁的核心） |
| `counters()` | 只读访问内部 HashMap |

**为什么字段是私有的**：

`counters` 字段通过 `counters()` 方法提供只读访问，外部代码无法绕过 `increment()` 直接修改计数器。这保护了"计数器只能递增"这一不变量——任何对计数器的修改都必须经过 `increment()`。

**设计决策**：

- **HashMap 而非固定数组**：版本向量通常很稀疏——局域网中只有 3-5 台设备。使用 HashMap 避免为不存在的设备分配空间。当新设备加入时，无需重新分配整个结构。
- **未知设备返回 0**：`get()` 对未知设备返回 0 而非 `Option<u64>`。这简化了比较算法：在版本比较中，设备不存在等价于计数器为 0，语义上正确（新设备从未修改过文件）。
- **Default 实现**：提供 `Default` 以便在 `FileInfo` 等结构中方便构造默认值。

**新手要点**：

HashMap 的 `entry` API（`self.counters.entry(device).or_insert(0)`）是现代 Rust 的惯用模式。它查找键，如果不存在就插入默认值，然后返回可变引用——一次哈希计算完成"查找或插入"操作，避免了先 `contains_key` 再 `insert` 的两次哈希开销，同时也绕过了借用检查器对于"先读后写"模式的限制。

### 3. VersionRelation —— 版本关系

```rust
pub enum VersionRelation {
    Dominates,  // 我方严格更新
    Dominated,  // 对方严格更新
    Equal,      // 完全相同
    Concurrent, // 冲突（分叉）
}
```

这是版本向量比较的四种可能结果，对应于向量时钟理论中的 happen-before 关系。

**为什么用 enum 而非整数编码**：

将结果建模为枚举而非 `i8` 或字符串，确保 `match` 语句的穷尽性——编译器会检查所有分支是否被处理。如果将来添加新的关系类型，所有 `match` 处都会收到编译错误，不会产生静默的 bug。这是 Rust 类型系统提供的安全保障，在 C 或 Go 等语言中难以实现。

### 4. FileInfo —— 文件元数据

```rust
pub struct FileInfo {
    pub name: String,           // 相对路径
    pub size: u64,              // 文件大小（字节）
    pub hash: Vec<u8>,          // SHA-256 哈希（32 字节）
    pub mtime: i64,             // Unix 时间戳
    pub version: VersionVector, // 版本向量
    pub modified_by: ShortID,   // 最后修改者
    pub deleted: bool,          // 墓碑标记
}
```

FileInfo 是同步系统的"账本条目"。每个被追踪的文件有唯一的 FileInfo，记录了它的当前状态以及谁在何时修改了它。

**字段语义**：

- **name**：文件在同步文件夹内的相对路径，如 `docs/report.txt`
- **hash**：文件内容的 SHA-256 指纹。用于判断文件内容是否真正不同——mtime 可能因文件复制或时区调整而改变，但 hash 只有在内容变化时才会变化
- **version**：版本向量，这个文件在整个分布式系统中的同步时钟
- **deleted**：文件被删除时，不会从数据库中移除记录，而是标记为 `true`。这个"墓碑"告诉其他设备该文件已被删除，而非"我们还没同步到它"

## 核心算法：版本向量比较

### 问题背景

在分布式文件同步中，最核心的问题是：**两台设备上同一个文件的两个版本，谁更新？还是它们冲突了？**

如果只有一个设备在修改文件，答案很简单——修改次数多的更新。但如果两台设备同时修改了同一个文件（比如笔记本电脑和实验室主机上的同一份笔记），情况就复杂了：两个版本都包含了对方没有的修改，冲突就发生了。

版本向量正是为解决这个问题而设计的。

### 算法描述

1. 收集两个版本向量中出现的所有设备 ID（键的合集）
2. 对每个设备，比较该设备在两个版本中的计数器
3. 用两个布尔标志 `self_behind` 和 `other_behind` 跟踪比较状态
4. 根据标志组合判定最终关系

### 实现代码

```rust
pub fn relation(&self, other: &VersionVector) -> VersionRelation {
    // 收集所有键（使用 HashSet 去重）
    let mut keys: HashSet<&ShortID> = self.counters.keys().collect();
    keys.extend(other.counters.keys());

    let mut self_behind = false;   // 是否存在 self < other 的键
    let mut other_behind = false;  // 是否存在 self > other 的键

    for key in keys {
        let s = self.get(key);  // 未知键自动返回 0
        let o = other.get(key);
        if s < o { self_behind = true; }
        else if s > o { other_behind = true; }
    }

    // 四个象限对应四种关系
    match (self_behind, other_behind) {
        (false, false) => VersionRelation::Equal,
        (true, false)  => VersionRelation::Dominated,
        (false, true)  => VersionRelation::Dominates,
        (true, true)   => VersionRelation::Concurrent,
    }
}
```

### 算法图解

用四个典型场景展示。假设系统中有两台设备 A 和 B：

**场景 1：相等（Equal）**
```
向量 X: {A: 1, B: 1}
向量 Y: {A: 1, B: 1}

逐键比较:
  A: 1 vs 1 → 相等
  B: 1 vs 1 → 相等

self_behind = false, other_behind = false
结果: Equal → X 和 Y 完全相同，无需同步
```

**场景 2：X 领先（Dominates）——直接覆盖**
```
向量 X: {A: 2, B: 1}    ← 设备 A 修改了 2 次
向量 Y: {A: 1, B: 1}    ← 旧版本

逐键比较:
  A: 2 vs 1 → X 领先 (other_behind = true)
  B: 1 vs 1 → 相等

self_behind = false, other_behind = true
结果: Dominates → Y 的修改是 X 的子集，X 可以安全覆盖 Y
```

**场景 3：冲突（Concurrent）——需要仲裁**
```
向量 X: {A: 2, B: 1}    ← A 修改了，但没看到 B 的第 2 次修改
向量 Y: {A: 1, B: 2}    ← B 修改了，但没看到 A 的第 2 次修改

逐键比较:
  A: 2 vs 1 → X 领先 (other_behind = true)
  B: 1 vs 2 → X 落后 (self_behind = true)

self_behind = true, other_behind = true
结果: Concurrent → 两个版本各自包含对方不知道的修改 → 冲突
```

**场景 4：Y 领先（Dominated）——需要拉取**
```
向量 X: {}               ← 新加入的设备，本地无记录
向量 Y: {A: 3, B: 2}    ← 网络中已有的版本

逐键比较:
  A: 0 vs 3 → X 落后 (self_behind = true)
  B: 0 vs 2 → X 落后 (self_behind = true)

self_behind = true, other_behind = false
结果: Dominated → X 完全落后于 Y，应从 Y 拉取
```

### 对称性

版本向量比较在语义上是对称的，这个性质被显式验证：

```
X.relation(&Y) == Dominates  ⇔  Y.relation(&X) == Dominated
X.relation(&Y) == Concurrent ⇔  Y.relation(&X) == Concurrent
X.relation(&Y) == Equal      ⇔  Y.relation(&X) == Equal
```

## 4 级冲突仲裁

版本向量比较只是冲突检测的第一步。当 `relation()` 返回 `Concurrent` 时，PolySync 使用 4 级仲裁来决定哪个版本胜出。这个设计借鉴了分布式系统（如 Dynamo、Cassandra）中的冲突解决思路：

```
级别 1: 版本向量比较（本阶段实现）
  → 先尝试用数学方式判断因果顺序
  → 如果得出 Equal / Dominates / Dominated，直接使用结果

级别 2: 文件内容哈希（SHA-256）
  → 如果两个文件内容完全相同，选哪个都行
  → 这是"不同路径产生了相同内容"的情况

级别 3: 修改时间戳（mtime）
  → 如果内容不同，看谁修改得更晚
  → 注意：mtime 不可完全信任（可能被修改），但在大多数场景下有效

级别 4: 设备 ID 字典序
  → 如果上述手段都无法分辨，用设备 ID 做确定性选择
  → 保证任意两台设备做仲裁时得出相同结论
```

第 2-4 级在后续阶段实现。本阶段提供了基础的版本向量比较逻辑。

## 遇到的难点及解决方案

### 难点 1：HashMap<ShortID, u64> 的 JSON 序列化

**问题**：JSON 对象的键必须是字符串。如果直接使用 `#[derive(Serialize)]`，ShortID 会被序列化为数字 `43981`，无法作为 JSON 对象的键。若手动格式化为字符串，又需要处理"反序列化时从哪里解析"的问题。

**排查过程**：

1. 首先尝试 `#[derive(Serialize, Deserialize)]` 在 `ShortID` 上——编译通过，但序列化后 HashMap 的键是数字，在 JSON 标准中对象键必须是字符串，serde_json 会报运行时错误。
2. 考虑使用 `#[serde(transparent)]`——不适合，因为 ShortID 需要序列化为字符串而非数字。
3. 最终方案：手动实现 `Serialize` 和 `Deserialize` trait。

**解决方案**：

```rust
// 序列化：通过 Display 输出 hex 字符串
impl Serialize for ShortID {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

// 反序列化：先取 String，再通过 FromStr 解析
impl<'de> Deserialize<'de> for ShortID {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        ShortID::from_str(&s).map_err(serde::de::Error::custom)
    }
}
```

JSON 输出效果：`{"counters": {"0000000000000001": 2, "000000000000abcd": 1}}`

**教训**：`serializer.collect_str(self)` 是一种便利方法——它自动调用 `Display::fmt()` 并将结果序列化为 JSON 字符串，无需手动格式化再写出。`serde::de::Error::custom` 可以将任意错误信息转换为 serde 框架的错误类型。

### 难点 2：键去重与引用借用

**问题**：`self.counters.keys()` 和 `other.counters.keys()` 的合集可能包含重复键。如果把所有键收集到一个 `Vec` 中而不去重，同一个设备会被比较两次。虽然重复比较不会产生错误结果（比较逻辑是幂等的），但语义上不清晰，且有微小的性能浪费。

**解决方案**：使用 `HashSet<&ShortID>` 自动去重：

```rust
let mut keys: HashSet<&ShortID> = self.counters.keys().collect();
keys.extend(other.counters.keys());
```

**为什么传引用**：`HashSet<&ShortID>` 而非 `HashSet<ShortID>`。ShortID 虽然实现了 `Copy`（可以直接复制），但使用引用更清晰地表达了"我们只是借用键来做比较，不需要所有权"。Rust 社区倾向于默认使用引用，只在需要所有权传递时才取所有权。

### 难点 3：TDD 方法论与一次性实现的矛盾

**问题**：根据 TDD（测试驱动开发）方法论，应该先写测试让它失败（RED），再写实现让它通过（GREEN），最后重构（REFACTOR）。但在数据模型这种"接口先行"的场景中，类型结构必须在测试编译前就存在。

**实际做法**：采用"骨架先行"策略：
1. 先定义结构体和函数签名（骨架），函数体用 `todo!()` 占位
2. 编写测试代码，此时测试可编译但运行失败（RED）
3. 依次实现每个函数，每实现一个就运行对应测试（GREEN）
4. 所有测试通过后，检查代码是否可以简化或优化（REFACTOR）

在本阶段，由于模块相对独立且复杂度适中，骨架和实现在同一个编辑周期内完成。后续更复杂的模块中将严格拆分 RED→GREEN→REFACTOR 循环。

### 难点 4：新类型的 Default 实现取舍

**问题**：`VersionVector` 实现了 `Default`，但 `ShortID` 没有。这个决定是否有原则可循？

**决策原则**：一个类型是否应该实现 `Default`，取决于是否存在一个"显而易见的默认值"。

- `VersionVector` 的默认值是空映射（`HashMap::new()`），这是明确且有用的——新文件、新设备都从空版本向量开始。
- `ShortID` 没有合理的默认值——设备 ID 必须来自证书指纹，随意默认为 `0` 是危险的，可能隐藏"ID 未正确初始化"的 bug。

这个非对称设计是刻意的。Rust 的类型系统允许在无法提供合理默认值时**不实现** Default——这正是"让类型说真话"的体现。

## 测试策略与设计

### 测试矩阵

本阶段编写了 19 个单元测试，按测试目标组织：

**ShortID（7 个）**：

| 测试函数 | 覆盖的能力 |
|---|---|
| `creates_shortid` | 构造与取值 |
| `display_formats_as_16_char_hex` | Display 输出固定 16 位 hex |
| `from_str_parses_hex` | FromStr 正常解析 hex 字符串 |
| `from_str_rejects_wrong_length` | 输入长度错误的错误信息 |
| `from_str_rejects_invalid_hex` | 非法字符（如 `gh`）的错误处理 |
| `shortid_serde_roundtrip` | JSON 往返：序列化 → 反序列化 → 相等 |
| `shortid_equality_and_hash` | Eq 和 Hash trait 正确性 |

**VersionVector（9 个）**：

| 测试函数 | 覆盖的能力 |
|---|---|
| `new_is_empty` | 初始状态正确 |
| `increment_adds_device` | 首次递增自动创建设备条目 |
| `increment_increases_counter` | 连续递增计数累计正确 |
| `get_returns_zero_for_unknown` | 未知设备返回 0 的语义 |
| `relation_equal_empty` | 两个空向量的关系 |
| `relation_equal_same_counters` | 相同计数器判定为 Equal |
| `relation_dominates` | 领先/落后关系及对称性 |
| `relation_concurrent` | 冲突关系及对称性 |
| `version_vector_serde_roundtrip` | JSON 往返正确性 |

**FileInfo（3 个）**：

| 测试函数 | 覆盖的能力 |
|---|---|
| `fileinfo_serde_roundtrip` | JSON 往返正确性 |
| `fileinfo_not_deleted_by_default` | deleted 字段初始为 false |
| `fileinfo_version_tracks_modifications` | 版本向量与修改者正确关联 |

### 设计原则

1. **测试行为而非实现**：`relation_dominates` 验证比较结果，不关心内部 HashMap 的布局或迭代顺序。
2. **对称性隐式验证**：在 `relation_dominates` 和 `relation_concurrent` 中，验证 `a.relation(&b)` 和 `b.relation(&a)` 的对称关系。
3. **边界全覆盖**：空向量、未知键、非法输入、零长度——所有边界都编写专门测试。
4. **错误路径必须测试**：`from_str_rejects_wrong_length` 和 `from_str_rejects_invalid_hex` 确保错误处理路径也被覆盖。

## 模块在系统中的位置

数据模型层是系统中**最底层的模块**，被所有其他模块依赖：

```
                      model (本阶段)
                        ↑
        ┌───────────────┼───────────────┐
        │               │               │
    protocol        scanner         config
    (阶段 3)        (阶段 5)        (阶段 4)
        ↑               ↑
        │               │
    ┌───┴───┐       ┌───┴───┐
    │       │       │       │
  server  client  versioner ignore
  (阶段8) (阶段9)  (阶段7) (阶段6)
```

所有上层模块通过 `use polysync::model::{ShortID, VersionVector, ...}` 引用这些类型。

**为什么模型层要第一个实现**：模型定义了"词汇表"——系统中所有通信都使用这些类型。在协议层、存储层、业务逻辑层实现之前，先确定这些类型的形状，可以避免后期因接口不匹配而大规模重构。

## 代码统计

| 指标 | 数值 |
|---|---|
| 源代码行数 | 136 |
| 测试代码行数 | 186 |
| 公开类型 | 4 (ShortID, VersionVector, VersionRelation, FileInfo) |
| 公开方法 | 10 |
| 单元测试数 | 19 |
| 测试覆盖率 | 100%（函数级别） |

## 参考资料

- [Version Vectors — Wikipedia](https://en.wikipedia.org/wiki/Version_vector)：版本向量的理论基础
- [Rust Newtype Pattern — Rust by Example](https://doc.rust-lang.org/rust-by-example/generics/new_types.html)：Rust 官方 newtype 模式教程
- [Custom Serialization — serde](https://serde.rs/custom-serialization.html)：serde 自定义序列化完整指南
- [HashMap Entry API — Rust std](https://doc.rust-lang.org/std/collections/struct.HashMap.html#method.entry)：entry API 文档及使用示例
- [Dynamo: Amazon's Highly Available Key-value Store](https://www.allthingsdistributed.com/files/amazon-dynamo-sosp2007.pdf)：版本向量在工业界的经典应用
