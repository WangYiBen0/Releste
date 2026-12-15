# 核心不变量 - 理由与示例

英文原文：[`core-invariants.md`](core-invariants.md)（如有出入，以英文版为准）。

`AGENTS.md` 4 用一句话列出每条规则。本文件解释它们为什么存在，以及违反它们
是什么样子。两者有出入时，以 `AGENTS.md` 为准。

## 4.1 Kernel 不得了解游戏逻辑

`crates/kernel` 是每个子系统都依赖的唯一 crate，所以它必须待在依赖图的
最底层。它只允许依赖 `math`。任何需要了解玩家、地图、渲染、音频、脚本或
网络的东西，都属于其他 crate 里的 `Service` 实现。

这个测试是机械的：`cargo tree -p releste-kernel` 不得列出任何业务 crate。
如果 kernel 的某个功能需要业务 crate，那这个功能就不该在 kernel 里。

## 4.2 地图是数据，不是代码

`.map` 文件声明房间、tile、实体、触发器和同步规则，不声明行为。实体引用
`EntityKindId`，由引擎注册表解析；地图里的 Lua 只能调用高层宿主接口
（`world`、`camera`、`audio`，以及入队辅助函数 `spawn`、`set_player_state`、
`end_cutscene`）。

这保证了地图可以跨引擎版本移植，并让热重载安全：解析地图绝不会执行任意
逻辑。

## 4.3 热重载不得重启或丢失会话状态

编辑器里的一次保存是一个 patch，不是重载。玩家保持位置、速度、状态与携带
物；静态实体按稳定 ID 做 diff；相机重新计算但不重置。冲突（房间缩小包住
玩家、实体消失）由 `crates/reload` 处理 - 见 `crates/reload/AGENTS.md`。

如果一次地图编辑无法表示为 patch，答案就是扩展 patch 集合，而不是重启
进程。写仅重启才能生效的改动之前请先讨论。

## 4.4 世界默认不同步

服务器是中继。它只知道玩家、头像、协作协议以及显式声明的同步事件 - 其他
一概不知。任何需要同步的实体都在地图里显式声明：

```toml
[[sync_rule]]
kind = "SharedDoor"
mode = "flag"
flag = "door_open"
```

不要添加隐藏的“全量同步”回退：客户端权威的世界是特性，同步必须显式开启。

## 4.5 过场动画不得触碰模拟

Lua 运行在命令队列的脚本一侧。`CutsceneBridge` 收集 `SimCommand` 值；模拟
在下个 tick 消费它们。Lua 从不持有 `&mut World`，从不设置位置，也从不推进
物理。

这条边界让脚本可以安全重载，并且不可能与固定时间步产生不同步。

## 4.6 原版格式只出现在构建阶段

运行时的 crate 不得包含 `.bin`、`.xnb`、`.meta` 或 FMOD `.bank` 数据的
解析器。这些格式由 `tools/content-pipeline`（见
`tools/content-pipeline/AGENTS.md`）转换成引擎格式：`.map`、`.atlas`、
`.toml`、`.ogg`、`.font`。

运行时依赖原版格式会让 FNA/MonoGame 这套被重写要摆脱的技术栈复活。

## 4.7 FMOD 可选且由用户提供（遗留路径）

默认技术栈是开源的（kira over cpal）。FMOD 只作为可选运行时插件存活，用于
比特级精确的原版混音，以及携带 FMOD bank 的 mod。核心 workspace 绝不在构建
阶段链接、探测或 `dlopen` FMOD；只有插件可以加载用户提供的库。缺失时记录
`AGENTS.md` 4.7 要求的错误并回退到 kira - 游戏必须能带声音完整游玩，因为
转换后的素材覆盖了原版音效集。

完整理由与迁移计划：`docs/audio-de-fmod.md`。

## 4.8 新增依赖

`[workspace.dependencies]` 是白名单。某个 crate 需要新东西时，先把它加进
这里（一次讨论、一个版本），而不是直接加在 crate 里。这样 workspace 才能
保持单一 `Cargo.lock` 和每个库的单一副本。
