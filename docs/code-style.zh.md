# 代码风格 - 示例与理由

英文原文：[`code-style.md`](code-style.md)（如有出入，以英文版为准）。

`AGENTS.md` 5 是规则列表。本文件给出理由以及容易写错的模式。

## Rust

- **错误。** 库（`crates/*`、`tools/*`）使用 `thiserror` 并返回 `Result`。
  只有二进制（`crates/game`、`crates/editor`、`net-server`、
  `content-pipeline`）可以用 `anyhow`，且每个 `?`/`context` 都必须说明应用
  当时在做什么。
- **Panic。** 库 panic 是 bug。唯一的刻意例外是 `Kernel::with` 拒绝重复的
  service id：那是 `main` 里的装配错误，启动时失败比带着两个同名 service
  运行要好（`crates/kernel/AGENTS.md`）。
- **通道。** 默认用 `flume`（支持 async，MPMC）；热路径需要更高吞吐时用
  `crossbeam`。线程之间共享 `Mutex<State>` 是设计异味 - 把状态移到单一
  所有者后面，用消息通信。
- **分配。** 热路径（每帧模拟、批处理、混音）要预分配并复用。短命列表用
  `SmallVec`，实体用对象池，60 Hz 循环里不要 `format!`。
- **SIMD** 只有 profile 显示该阶段超出预算时才有理由使用（`AGENTS.md` 8.1），
  同时保留标量路径作为回退，并写测试对比两者。

## 命名与形态

- 模块命名描述其内容（`mixer`、`batch`、`watcher`），而不是层次（`utils`、
  `misc`、`manager`）。
- 公开 API 的文档注释要陈述契约而非实现：单位（`Fx`、帧、像素）、panic，
  以及调用方必须为 `unsafe` 保证什么。
- `unsafe` 块必须带 `// SAFETY:` 注释。自 edition 2024 起
  `unsafe_op_in_unsafe_fn` 默认开启，所以 `unsafe fn` 里的每个操作仍然需要
  内层 `unsafe {}`。

## 提交

`commit-msg` 钩子（`nix/scripts/releste-check-commit-msg.sh`）强制检查格式：

```text
<type>(<scope>)!: <imperative summary>

body: why, not what; reference issues and files
```

- 类型：`build chore ci docs feat fix perf refactor revert style test`。
- scope 是 crate 或模块（`player`、`map`、`reload`、`render`、`workspace`、
  `repo`）；多个 scope 用逗号分隔：`fix(game,render):`。
- 冒号前的 `!` 标记破坏性变更。
- 标题 <= 72 字符，结尾不加句号，并且读起来是指令（`drop`，而不是
  `dropped`）。
- 合并提交、git 生成的 `Revert "..."` 以及 `fixup!` / `squash!` / `amend!`
  标题豁免。

## 文本与编码

- 每个已跟踪文件都是 ASCII（`0x00`-`0x7F`）。`locales/` 下的本地化目录、
  `CONTRIBUTING-i18n.md` 和中文翻译（`*.zh.md`）是仅有的例外；`ascii` 钩子
  豁免匹配 `*l10n*`、`*i18n*`、`*locale*`、`*.po`、`*.ftl`、`*.zh.md` 的
  路径。翻译与英文原文有出入时，以英文为准。
- 用 `->` 表示箭头，`x` 表示乘号，`<=` / `>=` 表示比较，`...` 表示省略号，
  `-` 代替破折号，用 `AGENTS.md 5.4` 代替节符号。
- 用 ASCII（`|--`、`` `-- ``、`|`）画树和图示，列对齐。
- `nix build .#checks.<system>.pre-commit` 会对全仓库运行 ascii、whitespace、
  eof、line-ending、nixfmt 和 rustfmt 钩子；推送前先在本地运行同样的钩子。
