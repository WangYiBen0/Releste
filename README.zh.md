# Releste

英文原文：[`README.md`](README.md)（如有出入，以英文版为准）。

一个从零重写的 2D 精确平台引擎（Rust）。

- **热重载地图是一等公民**：游戏运行时编辑 `.map`，一秒内生效，无需重启进程
- **复用原版 Celeste 美术 / 音频 / 地图数据**：离线一次性转换，运行时只读取
  自有格式
- **客户端权威联机**：服务器是纯中继，世界状态默认不同步
- **跨平台**：Windows / Linux / macOS（aarch64）

规则见 [`AGENTS.md`](AGENTS.md)，与原版的有意差异见
[`docs/intentional-deviations.md`](docs/intentional-deviations.md)，尚未完成的
部分见 [`docs/implementation-status.md`](docs/implementation-status.md)。

## 使用 Nix 构建（推荐）

所有构建与检查都通过 flake 输出完成，**与 CI 完全一致**。

```bash
# 全部（格式 / clippy / 文档 / 测试 / 钩子 / 二进制）
nix flake check

# 单项检查
nix build .#checks.x86_64-linux.fmt            # rustfmt + nixfmt --check
nix build .#checks.x86_64-linux.clippy         # -D warnings
nix build .#checks.x86_64-linux.doc            # rustdoc -D warnings
nix build .#checks.x86_64-linux.unit-tests     # workspace 单元/集成测试
nix build .#checks.x86_64-linux.lua-tests      # 开启 lua feature 的脚本引擎测试
nix build .#checks.x86_64-linux.fmod-probe     # FMOD 代际检测
nix build .#checks.x86_64-linux.pre-commit     # git 钩子
nix build .#checks.x86_64-linux.nextest        # cargo-nextest

# 可执行文件
nix build                                # 全部二进制 -> result/bin/{releste,releste-editor,releste-net-server,releste-content-pipeline,smh2releste}
nix build .#packages.x86_64-linux.full   # 额外开启 lua + gamepad feature

# 开发 shell（会安装 git 钩子）
nix develop

# 格式化
nix fmt
```

**为什么用 Nix**：`lua` feature 需要 `make` 来构建 vendored LuaJIT，`gamepad`
需要 `udev` + `pkg-config`。flake 提供这一切，所以完整构建在任何机器上都能
复现，而不依赖宿主机碰巧装了什么。

### 固定的工具链

`rust-toolchain.toml` 是 **Cargo 与 Nix 共享的唯一事实来源**：

```toml
[toolchain]
channel = "1.98.1"
components = ["rustfmt", "clippy", "rust-analyzer", "rust-src"]
```

flake 通过 fenix 的 `fromToolchainFile` 读取它，因此本地 `cargo fmt` 与 CI 的
`nix build .#checks.*.fmt` 使用**同一个固定版本的 rustfmt**。pre-commit 的
`rustfmt` 钩子也使用该工具链。

这避免了我们踩过的坑：nixpkgs 和另一个 Rust overlay 可能带不同版本的 rustfmt，
它们互相改写输出，导致“本地绿、CI 红”。

## 使用 Cargo 构建（快速迭代）

```bash
cargo r                            # 运行游戏（与 `nix run .` 是同一个二进制）
cargo r -- --headless --frames 600 # headless CI 冒烟：打印帧报告后以 0 退出
cargo build --workspace
cargo test --workspace             # 默认 feature 的 workspace 测试
cargo run -p releste-editor
cargo run -p releste-net-server -- --port 7777
cargo run -p releste-content-pipeline -- \
    --source references/Celeste/Content --output . --namespace Gameplay --verify
# 把 Everest Skin Mod Helper 皮肤重新打包成发行用的 `resources/<namespace>/`
# 布局（ROADMAP 附录 C）。支持 `.zip` 或解包后的 mod 目录；
# `--namespace` 是 `--skin` 选择的 id，默认取压缩包/目录名。
cargo run -p releste-content-pipeline --bin smh2releste -- \
    path/to/Skin.zip --resources-root resources --namespace MySkin
cargo r -- --skin MySkin           # 使用该皮肤游玩
```

转换命令直接把常规开发运行时写到仓库根目录：`resources/Gameplay/{atlas,audio,dialog,skins}`
和 `maps/Gameplay/*.map`。加上已跟踪的 `plugins/` 目录和可选的用户提供
`libs/`，这就是附录 C 的布局。转换后，`cargo r` 既不需要 `--root` 也不需要
`--map`；只写地图名的旧场景文件仍会在单个命名空间内解析。只有确实要生成
旧版扁平布局时才用 `--flat`。

## Crate 布局

| Crate                    | 职责                                                 |
| ------------------------ | ---------------------------------------------------- |
| `crates/math`            | 定点数 `Fx`（16.16）、`Vec2`、`Rect`                 |
| `crates/kernel`          | `Service`、`EventBus`、`FrameId`、主循环             |
| `crates/world`           | ECS、稳定实体 ID、Schema、重叠解析                   |
| `crates/map`             | `.map` 二进制格式（版本头）、diff                    |
| `crates/reload`          | FileWatcher（防抖）、Patch、回滚                     |
| `crates/input`           | 虚拟按键、边沿检测、输入缓冲                         |
| `crates/script`          | `CutsceneBridge`、`SimCommand` 队列                  |
| `crates/render`          | 相机、图集、批处理、wgpu 后端                        |
| `crates/audio`           | 总线混音、每 tick 命令派发、优先级抢占、FMOD 后端   |
| `crates/net-client`      | 协作协议、搬运状态机、会话插值                       |
| `crates/net-server`      | 纯中继（不理解地图内容）                             |
| `crates/plugin-host`     | `.so` 插件加载器：清单、Fiber、作用域、注册表、ABI   |
| `crates/game`            | `releste` 二进制：窗口循环、模拟、插件启动、地图热重载 |
| `crates/editor`          | egui 编辑器、自动生成的 Schema 面板、撤销栈          |
| `tools/content-pipeline` | 原版素材 -> 引擎格式                                 |
| `plugins-src/clock`      | 示例独立插件（按 ABI 构建的 cdylib）                 |

`crates/game` 是集成 crate；它尚未模拟的子系统列在
[`docs/implementation-status.md`](docs/implementation-status.md)。

## 调试（面向 LLM 的工具）

用于追查与原版 Celeste 行为差异的确定性、机器可读工具。完整指南：
`.agents/skills/releste-vanilla-audit` 6。

```bash
# 每个 tick 的玩家轨迹（JSONL，自描述头部，同时给出 px/s 与 px/tick）
cargo run --bin releste -- --headless --frames 600 --trace .devtmp/run.jsonl

# 带断言的确定性场景回放（不匹配时退出码 1）
cargo run --bin releste -- --script crates/game/tests/scenarios/walk_and_stop.toml

# 运行时实际解析了什么（出生点、图集、tile 行、实体）
cargo run --bin releste -- --dump-map .devtmp/map.json

# 玩家碰撞箱 + 实时读数叠加层（游戏内按 `~` 开关）
cargo run --bin releste -- --debug-overlay --screenshot .devtmp/overlay.png --frames 3

# 验证 split-source 引用（路径、行号范围、可选片段）
cargo run -p releste-game --example citation_audit -- --coverage
cargo run -p releste-game --example citation_audit -- --find "private void ClimbHop"
```

场景放在 `crates/game/tests/scenarios/` - 期望值必须能从
`references/Celeste.exe.cs.d` 推导（引用文件与行号），而不是照抄引擎当前的
输出。

### 日志

控制台级别与文件级别相互独立，与原版完全一致：发行版本中控制台保持安静，
而文件保留诊断问题所需的详细程度。

| 位置 | Debug 构建 | Release 构建 |
|---|---|---|
| 控制台 | 全局 WARN，本项目 INFO | 仅 WARN |
| `log.txt` | INFO | INFO |

- `log.txt` 写在可执行文件旁边（与原版一致），下次启动时上一次会话会被移到
  `LogHistory/log_<yyyyMMdd_HHmmss>.txt`（空日志直接删除而不归档）。时间戳
  使用 UTC，因为引擎不携带时区数据库。
- `RELESTE_LOG_FILENAME` 指定其他文件名（对应原版的
  `EVEREST_LOG_FILENAME`）；被覆盖的名字不做轮转。
- `--no-log-file` 完全跳过文件（对应原版的 `--nolog`）；控制台不受影响。
- `-v` / `-vv` 把控制台级别提高到 debug / trace，`--log <directive>` 或
  `RUST_LOG` 直接覆盖控制台指令。文件始终保留原版的级别，所以调低控制台
  不会丢失日志。

## 配置

设置是分层的，优先级由低到高。每层按字段合并，且游戏运行期间每层都会重新
读取 - 无需重启：

1. **编译进二进制的 `config.toml`**（`crates/game/config.toml`）。它是完整
   默认值，所以 Rust 里不硬编码任何配置；
2. **用户配置**：
   `$XDG_CONFIG_HOME/releste/config.toml`（回退 `~/.config/releste/config.toml`），
   macOS 上是 `~/Library/Application Support/releste/config.toml`，
   Windows 上是 `%APPDATA%\releste\config.toml`；
3. `<root>/settings.toml` - 便携 / 按安装目录的覆盖，故意高于用户配置。

`--config <PATH>` 或 `RELESTE_CONFIG_FILE` 会用这一个文件替换第 2、3 层；
第 1 层仍然在其下生效。

```toml
# Releste configuration.
[keys]
left = ["ArrowLeft"]
right = ["ArrowRight"]
up = ["ArrowUp"]
down = ["ArrowDown"]
jump = ["KeyC"]
dash = ["KeyX"]
grab = ["KeyZ", "KeyV", "ShiftLeft"]

[skin]
# Atlas namespace of the player reskin, e.g. "Foxeline" or "Niko".
# Empty is the vanilla player. Convert a mod with smh2releste first.
name = ""
```

按键名是 winit `KeyCode` 名称，按物理位置绑定（原版 `TranslateKeys`，
references/Celeste.exe.cs.d/Celeste/Settings.cs:288）。一个动作可以绑定多个键。

- 游戏运行时编辑任一层都会实时生效：`[keys]` 在下一次按键事件生效，`[skin]`
  从磁盘重建图集与动画表并重新上传纹理，玩家状态不受影响。
- 文件缺失、动作缺失或未知按键名会回退到下一层的值并记录警告；不会 panic。
  空的 `[skin] name` 也不算覆盖，所以只改按键的本地文件仍会保留用户皮肤。
- `--skin <NAME>` 为单次运行覆盖 `[skin]`（测试、快速实验）。固定的
  `--skin` *不会*热重载。
- `releste --write-config` 写出解析后的设置（当前值；文件尚不存在时以编译
  默认值初始化）并退出 - 这是获得可编辑起点的最快方式。
- 写入永远指向用户配置路径或显式的 `--config`/`RELESTE_CONFIG_FILE`，
  绝不写 `<root>/settings.toml`，因为它所在的可写安装目录可能是只读的。

## 实测管线输出

转换已在全部原版 Celeste 素材上端到端验证，运行时加载器会把输出读回来。
最近一次完整运行的计数记录在
[`docs/implementation-status.md`](docs/implementation-status.md)。

## 仓库不包含的内容

由于分发许可限制，以下内容**不提交**（由 `.gitignore` 被动忽略，并由
pre-commit 的 `restricted-content` 钩子主动拦截）：

- `references/` 的大部分（约 13 GB）：原版 Celeste 可执行文件 / DLL / 反编译源码（仅跟踪 `references/README.md`、`references/*.png` 截图和子模块链接）
- `assets/`、`assets-src/`、`resources/`、`maps/Gameplay/`：派生自原版素材的
  美术 / 音频 / 地图
- `libfmod.so` 及其他共享库：FMOD 是专有的，请自行提供
- 我们自己的二进制格式，例如 `.map`
- 任何构建输出

请自行从 <https://www.fmod.com/download> 获取 `libfmod.so`，并让
`RELESTE_FMOD_LIB` 指向它。

## FMOD 支持

仓库不 vendor 任何 FMOD 二进制（AGENTS.md 4.7）。开启 `fmod` feature 时：

- **构建阶段**：不需要也不探测 FMOD 库。后端在运行时动态加载，所以不装 SDK
  也能构建 workspace 的全部目标。
- **运行阶段**：`FmodBackend::new` 通过 `libloading` 打开库，并**根据符号
  识别 API 代际** - 三代 ABI 互不兼容，识别错误会静默失败：

  | 代际            | 关键符号                    |
  | --------------- | --------------------------- |
  | FMOD Studio     | `FMOD_Studio_System_Create` |
  | FMOD Ex (4.x)   | `FMOD_System_Create`        |
  | FMOD 3.x        | `FSOUND_Init`               |

  引擎只直接支持 Studio 代际；其他代际会被检测并明确报告。

- **位数必须匹配**：32 位 `.so` 无法被 64 位进程加载，反之亦然。这种情况会
  返回 `FmodUnusable` 并带上原始 `dlopen` 错误。

### 使用旧版 FMOD 时的三个陷阱

在野外遇到的旧 FMOD 共享库经常同时命中其中几个。启动前先检查：

```bash
# 1) 位数必须与进程匹配
file libfmod.so            # ELF 32-bit -> 只能被 32 位进程加载
readelf -h libfmod.so | grep -E "Class|Machine"

# 2) 确认 API 代际（决定能否使用）
readelf --dyn-syms -W libfmod.so | grep -oE "FMOD_Studio_System_Create|FMOD_System_Create|FSOUND_Init" | sort -u

# 3) 是否要求可执行栈（现代 glibc/内核会拒绝，并给出晦涩错误）
readelf -lW libfmod.so | grep GNU_STACK   # RWE 表示需要可执行栈
```

第三个问题的症状是 `dlopen` 报告
`cannot enable executable stack as shared object requires: Invalid argument`。
这是**安全加固**的结果，不是文件损坏：可以用 `execstack -c libfmod.so`
清除该标志（会修改专有二进制），或者使用允许可执行栈的旧环境。引擎**不会**
替用户做这个修改。

没有 `fmod` feature 时引擎使用 `NullBackend`，**混音逻辑（抢占 / 总线音量）
仍然完全可用并有测试覆盖**。音频命令每个游戏 tick 排空一次；重复事件不做
去重。

### 对照原版 Celeste 库进行验证

`crates/audio/src/fmod_studio.rs` 是基于 `libloading` 手写的 FMOD Studio 绑定
（符号在运行时解析，无链接期依赖）。它已经过端到端验证：针对原版
`libfmodstudio.so.10` 完成创建、初始化、加载 master / sfx bank 并启动事件。
实测的库表和精确调用顺序见 [`docs/audio-de-fmod.md`](docs/audio-de-fmod.md)
第 7 节。

头文件版本不是写死的：不同 FMOD 版本的编号不同，所以 `KNOWN_HEADER_VERSIONS`
从新到旧尝试，并记录实际被接受的那个。

复现方法（该库不提交，可以从 `references/` 复制出来）：

```bash
mkdir -p .fmod && cp references/Celeste/lib64/libfmod*.so.10 .fmod/
cd .fmod && ln -sf libfmod.so.10 libfmod.so && cd ..

RELESTE_FMOD_STUDIO_LIB="$PWD/.fmod/libfmodstudio.so" \
RELESTE_FMOD_BANKS="$PWD/resources/Gameplay/audio" \
LD_LIBRARY_PATH="$PWD/.fmod" \
  cargo test -p releste-audio --features fmod full_studio_pipeline -- --nocapture
```

## Lua 过场脚本

`lua` feature 启用 mlua + vendored LuaJIT（构建时需要 `make`）。

脚本**不能直接触碰物理状态**（AGENTS.md 4.5）：`world.*` / `camera.*` /
`audio.*` / `spawn` / `set_player_state` 只会把 `SimCommand` 值推入队列，
chunk 执行完后交给 `CutsceneBridge`，由模拟在下一帧消费。

示例见 [`maps/example_cutscene.lua`](maps/example_cutscene.lua)。

## Crunch / `.data` 载荷

原版 `.data` 载荷**不是 Crunch** - Monocle 的 `Crunch*` 分支实际上读取的是
`.png`。它们是逐命令的**像素 RLE**，`tools/content-pipeline/src/data.rs` 在
构建时把*打包的*图集页（`AtlasData.Packer`）解码成 PNG。哪些页被解码、哪些
仍然原样复制，记录在
[`docs/implementation-status.md`](docs/implementation-status.md)。

## 核心不变量

- **地图是数据，不是代码**：`.map` 里没有逻辑
- **热重载绝不重启或丢弃会话**：玩家位置 / 速度 / 状态 / 携带物全部保留
- **世界默认不同步**：同步通过地图的 `[[sync_rule]]` 显式声明
- **Lua 绝不触碰模拟**：所有副作用都以 `SimCommand` 入队
- **原版格式只出现在构建阶段**：运行时只读取我们自己的格式
- **模拟使用定点数**：`dt` 始终是 `Fx` 且始终为 1/60

## 测试

```bash
nix flake check                    # 全部（推荐）
cargo test --workspace             # 默认 feature 的 workspace 测试
cargo test --workspace --features releste-script/lua,releste-input/gamepad
                                   # + lua/gamepad（需要 make/udev/pkg-config）
cargo test -p releste-reload         # 包含热重载端到端测试（真实文件监听）
```
