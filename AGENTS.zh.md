# Releste 项目 Agent 约束

英文原文：[`AGENTS.md`](AGENTS.md)（如有出入，以英文版为准）。

## 1. 项目目标

Releste 是一个 **2D 精确平台引擎的从零重写**，目标如下：

- **平台跳跃正常游玩时的像素级一致性** - 进入正常游戏（不含菜单和编辑器）
  后，在相同输入与固定 RNG 种子下，画面与 `vanilla Celeste`（原版 Celeste）
  达到 99% 像素一致。
- **热重载地图是一等公民** - 运行中修改 `.map` 文件，几秒内生效，不重启进程。
- **复用原版 Celeste 美术、音频与地图数据** - 离线一次性转换，运行时只加载
  引擎自有格式。
- **客户端权威联机** - 服务器是纯中继；世界状态默认不同步。“不同步的世界”
  是特性，不是 bug。
- **跨平台**（Windows、Linux、macOS，以及潜在的 Wasm）。
- **完全掌控** - 不基于 Everest、FNA 或 MonoGame。

**这不是 Celeste 复刻。** 实体系统、地图格式、脚本层和网络层都经过重新设计；
与原版的有意差异列在 `docs/intentional-deviations.md`，玩家层面的差异列在
`docs/player-parity.md` 2。

## 2. 锁定的技术栈

| 层 | 技术 | 说明 |
|---|---|---|
| 语言 | **Rust**（stable，edition 2024） | 全项目统一 |
| 渲染 | **wgpu** + **winit** | 不使用 OpenGL，也没有 SDL 渲染层 |
| 音频 | **kira**（cpal transport） | 开源，可跑 wasm。FMOD 仅作为可选运行时插件 - 见 4.7 |
| 脚本 | **mlua**（feature = `luajit`, `vendored`） | 过场动画 + 房间逻辑 |
| 网络（传输） | **laminar**（默认）/ **quinn**（可选） | 半可靠 UDP / QUIC |
| 服务端 | **tokio** + **laminar** | 纯中继 |
| 序列化 | **serde** + **bincode**（运行时）/ **toml**（配置） | 二进制数据不用 JSON |
| 编辑器 UI | **egui** | 根据实体 schema 自动生成面板 |
| 日志 | **tracing** + **tracing-subscriber** | 带 span 的结构化日志 |
| 错误 | **thiserror**（库）/ **anyhow**（应用） | 库不得暴露 anyhow |
| 测试 | **cargo test** + **proptest** | 关键算法使用 proptest |
| CLI | **clap** | - |

**禁止使用：** `bevy_ecs`、`godot`、`macroquad`、`piston`，以及任何绑定
MonoGame/XNA/FNA 的库。

### 2.1 Rust 版本

- **Edition 2024。** 新稳定 edition 发布后尽快采用；没有 issue 不得降级。
- `rust-toolchain.toml` 固定开发工具链，是 Cargo 和 Nix 的唯一来源。保持
  最新的稳定版本。
- `Cargo.toml` 的 `rust-version` 是 **MSRV**，跟随 edition 下限（1.88，
  edition 2024 的 let-chains 需要）。代码用到更新的特性时再提高；不要随意
  提高。
- 不要添加 `#![feature(...)]`；workspace 必须在 stable 上构建。

## 3. 仓库结构

```text
releste/
  AGENTS.md         # 跨 crate 规则（本文件）
  crates/           # kernel, world, map, reload, render, audio, input, script,
                    #   plugin-host, net-client, net-server, editor, game, math
  tools/            # content-pipeline（原版素材 -> 引擎格式）
  plugins-src/      # 示例插件源码（独立的 cdylib workspace）
  docs/             # 设计笔记、一致性账本、实现状态
  plugins/          # 运行时插件清单 + .wasm / .so（热插拔）
  maps/<ns>/        # 编写的地图
  resources/<ns>/   # atlas/, audio/, dialog/, skins/ 素材包
  libs/             # 用户提供的可选原生库
```

- **命名空间共享。** `maps/<namespace>/` 与 `resources/<namespace>/` 使用同一
  个命名空间字符串；命名空间缺失时只警告，绝不崩溃。
- **`plugins/`、`resources/`、`libs/` 下的任何内容都不编译进二进制。** 它们
  都在运行时读取，这正是它们可以热插拔的原因。
- **Cargo workspace。** 只有一个 `Cargo.lock`，版本统一写在
  `[workspace.dependencies]`（见 4.8）。
- **规则嵌套。** 模块契约放在 `crates/*/AGENTS.md` 和
  `tools/content-pipeline/AGENTS.md`，只在读到对应区域时才加载。引用它们，
  不要在这里重复模块规则。

完整注释目录树与分发布局：`docs/repository-layout.md`。

## 4. 核心不变量

违反以下任一条，代码审查直接拒绝。原因与失败模式：`docs/core-invariants.md`。

### 4.1 Kernel 不得了解游戏逻辑

`crates/kernel/` 不得依赖 `world`、`render`、`audio`、`script`、`map` 或任何
业务 crate。它只知道 `Service`、`EventBus` 和 `FrameId`。

### 4.2 地图是数据，不是代码

`.map` 文件不含逻辑。实体通过 `EntityKindId` 引用注册表；地图 Lua 只能使用
高层宿主接口（`world`、`camera`、`audio`，以及入队辅助函数 `spawn`、
`set_player_state`、`end_cutscene`）。

### 4.3 热重载不得重启或丢失会话状态

修改 `.map` 后，玩家位置、速度、状态与携带物保持不变，静态实体按稳定 ID
做 diff，相机重新计算但不重置。如果某个改动无法表示为 patch，就扩展 patch
集合；绝不重启进程。

### 4.4 世界默认不同步

服务器是中继：只处理头像、协作协议消息和显式声明的同步事件。同步按实体
通过地图里的 `sync_rule` 显式开启；不要添加“全量同步”的回退方案。

### 4.5 过场动画不得触碰模拟

Lua 把 `SimCommand` 值排入 `CutsceneBridge` 队列；模拟在下个 tick 消费。
Lua 从不持有 `&mut World`，也从不修改物理。

### 4.6 原版格式只出现在构建阶段

运行时的 crate 不得解析 `.bin`、`.xnb`、`.meta` 或 FMOD `.bank`。这些格式
只存在于 `tools/content-pipeline/`。

### 4.7 FMOD 可选且由用户提供（遗留路径）

默认技术栈是 kira + cpal。FMOD 只作为可选运行时插件存在：不得 vendor，不得
在构建阶段链接/探测/`dlopen`，用户库缺失时按文档记录的 `tracing::warn`
回退到 kira。声音必须继续能从转换后的素材正常工作。

### 4.8 新增依赖

`[workspace.dependencies]` 是白名单。新增依赖必须先加到这里（或先开 issue
讨论）；不得在某个 crate 里直接添加白名单之外的依赖。

## 5. 代码风格

示例与理由：`docs/code-style.md`。

### 5.1 Rust

- CI 中启用 `#![deny(warnings)]`；任何局部 `#[allow]` 必须写明理由。
- 所有公开 API 都要有文档注释；`unsafe` 块必须带 `// SAFETY:`。
- 库错误使用 `thiserror`；库不得 panic - 返回 `Result`。唯一允许的 panic 是
  启动装配（`Kernel::with` 遇到重复 service id，`crates/kernel/AGENTS.md`）。
  应用可以使用 `anyhow` 并附加上下文。
- **模拟使用 `Fx`（定点数），绝不用 `f32`。** 只在渲染或输入边界转换。
- 绝不吞掉错误；至少带上下文 `tracing::warn`。
- 优先使用 `flume` / `crossbeam` 通道，而不是共享可变状态。
- 热路径避免分配（预分配、`SmallVec`、对象池）。
- 只有在 profile 显示该阶段超出预算时才使用 SIMD（8.1）。

### 5.2 命名

- 类型 `PascalCase`；函数/变量/模块 `snake_case`；常量
  `SCREAMING_SNAKE_CASE`。
- 不用匈牙利命名法，不加 `_t` / `_p` 后缀；模块按内容命名，而不是按层次命名
  （`mixer`、`batch`，而不是 `utils`）。

### 5.3 提交

- 每次提交只做一项逻辑改动。
- **Conventional Commits**：`type(scope)!: imperative summary`，标题 <= 72
  字符，结尾不加句号。
  - 类型：`build` `chore` `ci` `docs` `feat` `fix` `perf` `refactor` `revert`
    `style` `test`。
  - scope 是 crate/模块（`player`、`map`、`render`、...）、`workspace` 或
    `repo`；多个 scope 用逗号分隔（`fix(game,render): ...`）。
  - `!` 表示破坏性变更。
- `commit-msg` 钩子（`nix/hooks.nix`，
  `nix/scripts/releste-check-commit-msg.sh`）强制检查这条规则。合并提交、
  git 生成的 `Revert "..."` 以及 `fixup!` / `squash!` / `amend!` 豁免。
- 素材转换提交需要包含源素材路径。

### 5.4 文本与编码

- 每个已跟踪文件都是 **ASCII**（`0x00`-`0x7F`）。`locales/` 下的本地化目录、
  `CONTRIBUTING-i18n.md` 和中文翻译（`*.zh.md`）豁免（钩子同时豁免
  `*l10n*`、`*i18n*`、`*locale*`、`*.po`、`*.ftl`、`*.zh.md`）。
- 注释、文档和提交信息使用英文；`*.zh.md` 是英文原文的翻译，以英文版为准。
- 用 `->`、`x`、`<=` / `>=`、`...`、`-` 以及 `AGENTS.md 5.4` 代替对应的
  Unicode 符号；用 ASCII 字符画树（`|--`、`` `-- ``、`|`）。
- `nix build .#checks.<system>.pre-commit` 会对全仓库运行 ascii、whitespace、
  eof、line-ending、nixfmt 和 rustfmt 钩子。

## 6. 常用命令

```bash
# 构建
cargo build --workspace
cargo build -p releste-editor --release

# 运行
cargo run -p releste-editor                       # 地图编辑器
cargo run -p releste-net-server -- --port 7777    # 服务器
cargo run --bin releste                           # 游戏

# 内容管线（运行一次）
cargo run -p releste-content-pipeline -- \
  --source ../assets-src \
  --output ../assets \
  --namespace Gameplay \
  --verify

# 测试
cargo test --workspace
cargo test -p releste-game -- --ignored           # 只打印的渲染诊断

# Lint / 格式
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
nix build .#checks.<system>.pre-commit

# 性能剖析
cargo flamegraph --bin releste
```

## 7. 模块契约

这里只列跨 crate 的不变量；类型、规则与验证命令在每个契约文件里。

- **7.1 `kernel`** - `crates/kernel/AGENTS.md`。`dt` 始终是 `Fx` 且为 `1/60`。
- **7.2 `world`** - `crates/world/AGENTS.md`。实体 ID 为
  `blake3(area_id || room_name || kind_id || x || y)` 的前 8 字节。
- **7.3 `map`** - `crates/map/AGENTS.md`。格式以 ROADMAP 附录 E 为准；schema
  变更需要 `MAP_VERSION` 升级 + 链式迁移 + golden fixture。
- **7.4 `reload`** - `crates/reload/AGENTS.md`。热重载保留玩家与携带物状态，
  绝不重启进程（4.3）。
- **7.5 `script`** - `crates/script/AGENTS.md`。Lua 将 `SimCommand` 入队，
  从不触碰 `World`（4.5）。
- **7.6 `net-client`** - `crates/net-client/AGENTS.md`。`Up` / `Down` /
  `CarryMode`、搬运状态机、客户端权威中继（4.4）。
- **7.7 `content-pipeline`** - `tools/content-pipeline/AGENTS.md`。素材映射、
  `.atlas` 布局、`--flat`、bank 解码（4.6）。

## 8. 性能与测试

### 8.1 预算

目标帧时间：16.67ms（60 FPS）。

| 阶段 | 预算 | 监控方式 |
|---|---|---|
| 输入采样 | < 0.1ms | `tracing::span` |
| 模拟 tick | < 2ms | `tracing::span` |
| Lua 过场动画 | < 0.5ms | `mlua` 内部计时 |
| 渲染提交 | < 4ms | `wgpu` timestamp query |
| 音频 | < 0.5ms | kira mixer 回调计时 |
| 网络 | < 0.5ms | 自定义计数器 |

生产环境中用 `tracing` span 并以 1% 采样。如果某阶段超出预算 2 倍，开
issue 讨论。

### 8.2 测试策略

| 层 | 策略 |
|---|---|
| `kernel` | 单元测试 + property 测试（单调帧 ID、事件顺序） |
| `world` | 单元测试 + 快照往返（`snapshot` -> `restore` 幂等） |
| `map` | 往返（parse -> serialize -> parse 等于原文档） |
| `reload` | property 测试（随机 patch 序列，世界不变量保持） |
| `content-pipeline` | golden 测试（原始样本 -> 预期输出） |
| 端到端 | 本地网络两个 headless 客户端，协作场景 |

**例外：** 纯渲染与纯 UI 代码改用人工检查清单（链接在对应 crate 的
`AGENTS.md` 中）。

## 9. 热重载流程

这是项目的核心能力。**任何 PR 都不得使其退化。**

1. 用户在编辑器里修改 `.map` 并保存。
2. `reload` 的 `FileWatcher` 触发（100ms 防抖）。
3. `map` 解析新文件。
4. `reload::diff(old, new)` 生成 `Vec<Patch>`。
5. `Reload::apply(&mut world, patches)` 应用这批 patch：玩家/携带物状态保留，
   静态实体按 ID 做 diff，冲突被解决（`crates/reload/AGENTS.md`）。
6. `render` 收到 `WorldChanged` 并重建受影响的 GPU 资源。
7. 用户看到改动生效，会话不中断。

**验收：** 移动一段墙的拐角，保存，看到变化生效，玩家不被弹出，不掉帧。

## 10. 文档与状态

### 10.1 状态放在 `docs/`

本文件是**规范性**的：它描述必须成立的状态，而不是今天实现了什么。实现
状态、未完成的 TODO、已知缺陷以及“尚未完成”的说明放在
`docs/implementation-status.md`；计划放在 `ROADMAP.md`。

- 不要在本文件里添加复选框、状态表、日期、数量或“目前 / 尚未”之类说明。
- 某条规则暂时无法满足时，先实现最小的真实步骤，保留规则，并在同一次提交中
  向 `docs/implementation-status.md` 添加一条如实记录。
- 测试、钩子或 CI 检查是规则成立的唯一证明；如果没有任何机制能表达该规则，
  就在陈述该规则的那一节里说明。

### 10.2 参考材料

- 原版行为是参考，原版结构不是。移植某个行为时，在实现注释里记录其来源，
  以便审计移植（`docs/player-parity.md`）。
- 参考材料树只留在本地且不入库。其中的代码、素材、字符串和截图绝不进入
  仓库、构建、提交信息或运行时 crate（4.6）。
- 第三方联机设计仅供参考。Releste 不与它们兼容，不采用任何回滚或世界同步
  模型（4.4），论文或链接不是依赖。

---

**最后说明：** 如果这里的任何规则阻碍了正确的做法，请开 issue 讨论修改本
文件，而不是绕过它。
