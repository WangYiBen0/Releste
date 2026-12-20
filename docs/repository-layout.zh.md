# 仓库布局

英文原文：[`repository-layout.md`](repository-layout.md)（如有出入，以英文版为准）。

这是带注释的目录树。`AGENTS.md` 3 保留简短版本以及由此推出的规则；本文件
是参考。

```text
releste/
  Cargo.toml            # workspace
  Cargo.lock
  AGENTS.md             # 跨 crate 规则（本文件的父级）
  CONTRIBUTING-i18n.md  # 本地化流程（包含目录示例）
  ROADMAP.md            # 分阶段计划 + 附录 A-E 规格
  README.md
  flake.nix / flake.lock
  rust-toolchain.toml
  nix/                  # flake 模块 + lint 脚本（pre-commit 钩子、工具链）
  docs/                 # 设计笔记：audio-de-fmod、i18n、player-parity、状态
  locales/<locale>/     # 编辑器 UI 目录；非 ASCII 只允许在这里和 *.zh.md（AGENTS.md 5.4）

  crates/
    kernel/             # 主循环、ServiceRegistry、EventBus、FrameId
    world/              # ECS、EntityRegistry、Schema、组件
    map/                # 地图解析/序列化/diff
    reload/             # FileWatcher、Patch、冲突解析
    render/             # wgpu 渲染器、相机、批处理
    audio/              # 混音器 + 后端 trait（kira 默认，FMOD 可选插件）
    input/              # 输入采样（1kHz）、虚拟按键
    script/             # mlua 集成、CutsceneBridge
    plugin-host/        # 插件加载器、Fiber/作用域、能力注册表
    net-client/         # 客户端联机（头像、协作协议）
    net-server/         # 服务器（二进制 crate）
    editor/             # egui 地图编辑器（二进制 crate）
    game/               # `releste` 游戏二进制（窗口、模拟、插件启动）
    math/               # 定点数 Fx、Vec2、Rect

  tools/
    content-pipeline/   # 原版素材 -> 引擎格式（二进制 crate）

  plugins-src/          # 示例插件源码（独立 cdylib crate，
                        #   自己的 workspace；见 plugins-src/clock/README.md）

  # ---- 运行时 / 分发布局（ROADMAP 附录 C） ---------------------------
  # 发行后的目录形态。游戏相对于自身可执行文件解析这些路径 --
  # 绝不写死绝对路径。
  plugins/              # 插件清单 + .wasm / .so 产物，热插拔
  maps/<namespace>/     # 编写的地图；命名空间与资源命名空间一致
  resources/<namespace>/ # 素材包：atlas/、audio/、dialog/、skins/
                         #   （字体转换落地后有 fonts/ - 见
                         #   docs/implementation-status.md）
  libs/                 # 可选的用户提供原生库（只有遗留 FMOD 插件
                        #   需要它们）

  # ---- 构建输入（gitignored） ---------------------------------------
  assets-src/           # 原版 Celeste 素材（用户提供）
  assets/               # 转换后的输出（gitignored；见 README）
  references/           # 本地原版参考内容（除 README.md、*.png 截图和子模块链接外
                        #   均被 gitignore）
```

## 由目录树推出的规则

- **命名空间共享。** `maps/<namespace>/` 与 `resources/<namespace>/` 使用
  同一个命名空间字符串，因此图集和消费它的房间会一起解析。命名空间缺失是
  警告，绝不崩溃。
- **`plugins/`、`resources/`、`libs/` 下的任何内容都不得编译进二进制。**
  它们在运行时读取，这正是它们可以热插拔的原因（ROADMAP 附录 D）。
- **Cargo workspace。** 所有 crate 共享一个 `Cargo.lock`；版本写在
  `[workspace.dependencies]`。
- **规则嵌套。** 根 `AGENTS.md` 只放跨 crate 不变量；模块契约放在代码旁边
  （`crates/*/AGENTS.md`、`tools/content-pipeline/AGENTS.md`），只在读到
  该区域时才加载。
