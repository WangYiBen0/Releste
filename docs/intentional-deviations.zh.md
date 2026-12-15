# 与原版 Celeste 的有意差异

英文原文：[`intentional-deviations.md`](intentional-deviations.md)（如有出入，以英文版为准）。

Releste 复用 Celeste 的素材和地图数据，并且在目标所在之处移植其行为。它
**不是** Celeste 复刻：引擎、数据格式、脚本层和网络层都经过重新设计。本页
列出有意的差异，避免以后的审计误把其中某条当成 bug “修掉”。

玩家层面的差异（锚点、连续世界、缺失状态、绘制顺序、自动拼图 RNG、...）列在
[`docs/player-parity.md`](player-parity.md) 2。Ranked/联机差异在 ROADMAP 8.4。
本页所有内容的实现状态在
[`docs/implementation-status.md`](implementation-status.md)。

## 架构

- **不用 Everest、FNA 或 MonoGame。** 引擎是 Rust + wgpu + winit。Mod 是带
  清单和稳定 ABI 的插件，不是 MonoMod 补丁。Mod 提供的地图和素材走内容管线。
- **实体是数据驱动的。** 地图实体引用 `EntityKindId` 和属性 schema；行为
  存在于注册的工厂里，而不是地图代码里。不复刻原版的 `EntityList` 加 C#
  子类体系。
- **Kernel 不了解游戏逻辑。** 主循环、服务与事件总线与 world、render、
  audio、script 分开（AGENTS.md 4.1）。
- **用插件宿主代替运行时打补丁。** `.so` 和 `.wasm` 插件获得声明的能力；
  引擎核心不内置玩法、渲染器细节或音频后端（ROADMAP 阶段 3）。

## 数据格式

- **`.map` 是带版本的 `bincode` 容器**，提供显式的 `v_n -> v_{n+1}` 迁移，
  而不是原版的 `.bin` 加 XML 元数据。schema 变更会升级 `MAP_VERSION` 并添加
  golden fixture（ROADMAP 附录 E）。
- **素材离线转换一次。** 运行时只读引擎格式（`.atlas`、`.toml`、`.ogg`、
  `.font`）；原版 `.bin`、`.xnb`、`.meta` 和 `.bank` 文件绝不进入 `crates/`
  （AGENTS.md 4.6）。
- **地图与资源之间共享命名空间。** `maps/<ns>/` 和 `resources/<ns>/` 一起
  解析，而不是原版的全局内容树。

## 模拟

- **定点数、固定步长模拟。** 用 `Fx`（16.16）和恒定 1/60 的 `dt` 取代
  `float` 游戏时间；渲染侧负责插值。这让回放、测试和联机会话具有确定性。
- **热重载是保留会话的 patch。** 编辑 `.map` 会 diff 成 `Patch` 值并应用到
  运行中的世界；原版没有等价机制，需要重新加载关卡。
- **Lua 通过命令队列驱动过场。** 脚本把 `SimCommand` 入队；它们绝不直接
  触碰 `World` 或物理（AGENTS.md 4.5）。

## 联机

- **客户端权威世界 + 中继服务器。** 服务器不模拟、不解析地图；同步按实体
  通过 `sync_rule` 显式开启（AGENTS.md 4.4）。这刻意拒绝了 CelesteNet 风格
  mod 的“同步一切”假设。
- **搬运是一个带显式模式的小协议**（`Grab`、`Tether`、`Ride`、`Launch`），
  而不是原版单一的 Holdable 路径。

## 音频

- **kira 是默认后端**；FMOD 是可选的运行时插件，用于比特级精确的原版混音
  以及携带 bank 的 mod（AGENTS.md 4.7）。
- **Bank 离线解码**为 `samples/*.ogg` 加声明式的 `events.toml`；专有 bank
  绝不随发行版分发。迁移方案以及离开 FMOD Studio 混音器会失去什么，见
  [`docs/audio-de-fmod.md`](audio-de-fmod.md)。

## 渲染

- **wgpu + 显式的 320x180 目标**，最近邻放大；不模拟原版的 XNA/FNA 管线。
- **只绘制已实现的特效。** Bloom、位移、故障、调色以及水/镜面等表面都在
  `docs/implementation-status.md` 中列为缺失；只绘制而不模拟的系统是 bug，
  不是特性。
