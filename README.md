<div align="center">

<img src="docs/assets/banner.svg" alt="Red Alert Web · 100% Pure Rust 64-Bit Native & WebAssembly Engine" width="100%" />

**在同一个浏览器标签页或 64 位原生客户端里，以 100% 纯 Rust 引擎随时切换畅玩《红色警戒 2》原版、共和国之辉、尤里的复仇与心灵终结；核心库在万级单位压测下比传统 32 位实现快两到三个数量级。**

<p>
  <a href="docs/architecture.md"><img src="https://img.shields.io/badge/Rust-100%25%20Pure%2064--Bit-CE422B?style=for-the-badge&logo=rust&logoColor=white" alt="100% Pure Rust 64-Bit" /></a>
  <a href="docs/architecture.md#5-原生三端--web-同源与混合验证闭环"><img src="https://img.shields.io/badge/Target-Win%20%7C%20macOS%20%7C%20Linux%20%7C%20Wasm-1E293B?style=for-the-badge&logo=webassembly&logoColor=654FF0" alt="Windows, macOS, Linux, WebAssembly" /></a>
  <a href="#四版本支持矩阵"><img src="https://img.shields.io/badge/Editions-RA2%20%7C%20ROC%20%7C%20YR%20%7C%20MO-E11D48?style=for-the-badge" alt="Four Editions Supported" /></a>
  <a href="#lua-54-原生战役热重载与动态扩展"><img src="https://img.shields.io/badge/Scripting-Lua%205.4%20(piccolo)-2C2D72?style=for-the-badge&logo=lua&logoColor=white" alt="Lua 5.4 piccolo" /></a>
  <a href="docs/testing.md#手动-ci"><img src="https://img.shields.io/badge/CI-Manual%20Dispatch%20Only-38446B?style=for-the-badge&logo=githubactions&logoColor=white" alt="Manual CI Only" /></a>
</p>

<p>
  <a href="#简介">简介</a> ·
  <a href="#核心特性">核心特性</a> ·
  <a href="#四版本支持矩阵">四版本矩阵</a> ·
  <a href="#100-级性能实测与纯-rust-双端架构">100× 架构与基准</a> ·
  <a href="#lua-54-原生战役热重载与动态扩展">Lua 5.4 与热重载</a> ·
  <a href="#安装与本地资源准备">安装与资源</a> ·
  <a href="#快速上手与四版本切换">快速上手</a> ·
  <a href="#分级测试与手动-ci">测试与 CI</a> ·
  <a href="#目录结构与-m0m8-路线图">路线图</a>
</p>

</div>

## 简介

**Red Alert Web** 是面向《红色警戒 2》全系列经典版本的 **100% 纯 Rust 64 位现代引擎重制项目**。它从零构建，彻底告别 32 位遗留限制与 C/C++、Emscripten、SDL2 工具链依赖，用同一套确定性 Rust 工作区同时编译 **Windows / macOS / Linux 64 位原生客户端** 与 **WebAssembly 浏览器版本**（`wasm32-unknown-unknown`）。

原版 32 位引擎受限于单线程虚函数指针图、O(N²) 索敌、阻塞式 A\* 寻路与 DirectDraw 16 位 CPU 软光栅，在后期大军团混战、高分辨率屏幕和现代操作系统上频频卡顿与崩溃。Red Alert Web 通过 64 字节对齐 SoA ECS、分层空间位图、共享流场寻路、子文件级 BLAKE3 内容寻址存储，以及面向 R8 调色板 LUT 的 `SpriteInstance` 实例化渲染数据通路，在不改变原版逻辑帧速与经典微操手感的前提下，把模拟、寻路、索敌与资产传输压到远低于原版的开销；并内置纯 Rust `piccolo` Lua 5.4 沙箱，支持 **战役触发器转译、微秒级帧边界热重载、零 Rust 编译纯 Lua 造单位/道具/超武，以及四重安全远程 Mod 包流式动态挂载**。

具体哪些数据来自 `--release` 压测、哪些路径已在线上默认启用，见 [100× 级性能实测基线与渲染现状](#100-级性能实测与纯-rust-双端架构) 与 [架构文档](docs/architecture.md#3-性能实测账本与渲染现状)。

> [!IMPORTANT]
> 本仓库**仅提供纯 Rust 引擎源码、工程治理规范、测试框架与构建工具，不包含也不分发任何版权游戏资产**。游玩或运行本地真资产回归前，请按[本地资源规范](docs/resources.md)自行准备合法拥有的游戏副本。
>
> **当前阶段说明**：仓库处于 **15-Crate 双端可玩垂直切片阶段**——`Cargo.toml` 工作区的 15 个纯 Rust Crate、零依赖 `web/ra_loader.js` 加载器与 `tools/build_assets.py` 资产打包器均已合入 `main` 并可运行。M0–M7 的核心骨架（四版本解包与热切、规则与模拟、遭遇战/战役回路、Lua 热重载与远程包挂载）已落地主干，正持续迭代操作体验、寻路与 AI 节奏、真实地图加载和 GPU 渲染直通；M8 联机/录像仅有骨架，v1.0 尚未发布。详见 [M0–M8 路线图与当前状态](#目录结构与-m0m8-路线图)。

## 核心特性

| 特性 | 说明 |
| --- | --- |
| **100% 纯 Rust 64 位双端同源** | 零 C/C++、零 Emscripten、零 SDL2、零 `wasm-bindgen`；业务 Crate 强制 `#![forbid(unsafe_code)]`（仅 `ra-wasm-rng` 与 `ra-wasm` 的 FFI 边界有极小的审计面），单一 Cargo Workspace 输出 Windows / macOS / Linux 64 位原生客户端（`winit` + `wgpu` + `cpal`，`gui` feature）与 Web（`wasm32-unknown-unknown`，当前默认以 WebGL2 纹理呈现软件 RGBA8 帧缓冲，Canvas2D 兜底，128 帧 `AudioWorklet`）。 |
| **同标签页四版本随时无感热切换** | 对标 `lf2-web` 的增量切版体验：左侧边栏一键切换或直接通过 `?edition=ra2\|roc\|yr\|mo` 进入四大版本。基于子文件级 BLAKE3 CAS 差异清单与 IndexedDB `ra-cas-v1`，共享资产零重复下载，原版与共和国之辉切换增量仅 **`~2.4 MiB`**。 |
| **模拟内核百倍级性能** | `--release` 压测下，后期 10,000 单位 + 5,000 弹道稳态 Tick 由 `3,830 ms` 降至 **`0.92 ms`**（**4,143×**）；20,000 可见实体的 `SpriteInstance` 渲染准备为 **`0.811 ms`**（基准口径见 [性能基线](#100-级性能实测与纯-rust-双端架构)，**并非当前 Web 默认呈现路径的帧耗时**）；逻辑锁原版帧率，渲染层预留 120/240 Hz 子帧插值。 |
| **原生吸收 Ares/Phobos 扩展语义** | 绝不加载任何 32 位 Windows DLL 或 Syringe 注入器，在纯 Rust 规则层与 Lua 5.4 层原生兼容心灵终结 3.3.6 所需的 6 阵营、135 超武、200+ 自定义护甲、`AttachEffect` 与 `Shield` 语义，全平台零兼容层直跑。 |
| **战役触发器转译 + `132 µs` 热重载** | 分块 INI→Lua 5.4 转译器自动转译战役触发器、小队脚本与 Ares 扩展事件动作，配合事件订阅桶（加速 **146×**）与 `>= 256` 局部变量 POD 黑板，在 8/8 份真实心灵终结合作地图的黄金轨迹回归中与基线一致；帧边界热重载仅 **`132.1 µs`**，改脚本不掉线、不断档。 |
| **零 Rust 编译纯 Lua 造单位/道具/超武** | 提供声明式 `ra.define_unit` / `ra.define_weapon` / `ra.define_crate` / `ra.define_superweapon` DSL 与完整生命周期钩子，无需重编一行 Rust 即可制作全新阵营、单位、特效与道具箱。 |
| **四重安全远程资源与角色包流式加载** | 支持从网络或本地目录动态挂载 Ed25519 签名的 `pack.json` + CAS `blobs/<sha256>`，强制经过 POSIX 路径净化、解压前哈希校验、`Read::take` 防压缩炸弹与 Lua Fuel/堆上限预检，`ArcSwap` RCU 无锁挂载仅 **`1.25 µs`**。 |
| **三架构位级一致与跨平台联机** | 实测 `x86_64-pc-windows-msvc` == `aarch64-apple-darwin` == `wasm32-unknown-unknown` **12/12 摘要位级全等**，支撑 Windows / macOS / Linux / 浏览器跨端 2–8 人命令帧同步、可选 8-Tick 快照回滚与 KB 级确定性录像。 |

## 四版本支持矩阵

纯 Rust 解码器已对本地四套真实游戏镜像（总计 `225` 个 MIX 归档、`62,263` 个子文件、`3,547.7 MiB`）完成 **0 失败** 全量解码与跨版本去重实测：

| 版本 | URL / CLI 键名 | 原始体积 / 子文件 | 战役与地图规模 | 核心兼容与去重实测 |
| --- | :---: | :---: | --- | --- |
| **红警原版**（RA2 v1.006） | `ra2` | `438.4 MiB` / `6,765` | 盟苏 34 关战役 + 40 `.mmx` | 基础层：加密 `ra2.mix` / `language.mix` / `maps01..02.mix` 全纯 Rust RSA-319 + Blowfish 解密 |
| **共和国之辉**（Republic of China） | `roc` | `444.4 MiB`（独立包） | 继承原版 + 中国阵营覆写 | 零 DLL 钩子纯数据覆写；与 `ra2` CAS 重叠率 **`98.59%`**，热切增量仅 **`~2.4 MiB`（Zstd-19）** |
| **尤里的复仇**（YR v1.001） | `yr` | `804.5 MiB` / `13,678` | 14 关资料片战役 + 13 `.yro` | 完整支援尤里阵营、心灵控制、基因突变、奴隶矿场与坦克碉堡；与 `ra2` 重叠 `60.22%` |
| **心灵终结**（Mental Omega 3.3.6） | `mo` | `1,861.5 MiB` / `34,977` | 101 关单人 + 778 `MapsMO/` | 隔离 MO `u32::MAX` 反 XCC 哨兵条目恢复全部 `17,831` 子文件；纯 Rust 原生替代 `1,547` 处 32 位 DLL 补丁，支援 6 阵营（含焚风）、135 超武与 200+ 护甲 |

## 100× 级性能实测与纯 Rust 双端架构

> [!NOTE]
> 下表是 **`--release` 核心库与万级单位压测实测基线**（Apple M1 Pro、远程 Win64 Ryzen 7 9700X + RX 9070 XT、Node V8 Wasm32），衡量的是模拟、寻路、索敌、资产去重与渲染**数据准备**的上限，**不等于**浏览器里一局遭遇战的实际帧耗时，也不代表 GPU 直通呈现已是默认路径。完整 15-Crate 拓扑与渲染现状见 [docs/architecture.md](docs/architecture.md)。

**当前典型遭遇战帧耗时（Web 默认软件呈现路径）**：约 `1,260` 个可见精灵时，`ra_render_rgba` 的 CPU 光栅耗时中位数约 **`2 ms`**、P95 约 **`4 ms`**（自适应分辨率 RGBA8 帧缓冲 + 脏区块地形缓存 + 零分配精灵缓存），远低于 30 Hz 逻辑帧与 60 FPS 显示预算。

| 压测维度 | 传统 32 位 C++ 风格基线 | Red Alert Web 纯 Rust 64 位实测 | 实测收益 |
| --- | ---: | ---: | :---: |
| **万级单位后期稳态 Tick**（256×256, 10k 单位 + 5k 弹道） | `3,829.99 ms` | **`0.92 ms`**（Win64 10k 内核 `130.18 µs` / Wasm32 `332.16 µs`） | **4,143.4× 加速** |
| **10,000 单位索敌扫描**（命中结果 `8,764 == 8,764`） | `5,927.00 ms` | **`2.45 ms`**（两级 64 位空间位图） | **2,415.3× 加速** |
| **2,000 单位群体寻路**（HPA\* + Flow-Field） | `2,492.90 ms` | **`1.73 ms`** 冷 / **`74.8 µs`** 缓存命中 | **1,443× – 33,331×** |
| **20,000 可见实体 `SpriteInstance` 渲染准备**（1080p，`ra-render` 无头基准；GPU 3-Pass 设计值，Web 默认路径尚未启用） | `1,524.16 ms`（`0.66 FPS`） | **`0.811 ms`** / **`3` 次 Draw Call（设计值）** / `312.5 KiB` 上传 | **1,880× CPU / 6,667× DC（基准口径）** |
| **活跃显存与单实体内存** | `9,600 MiB` 显存 / `1,174–2,296 B` | **`57.5 MiB`** 显存（MO LRU `64 MiB`） / **`49.0 B`** 实体 | **167×–676× 显存 / 24×–46× 内存** |
| **全状态快照克隆 & Blake3 帧校验** | `24,908 µs` / `2,351 µs` | **`48.0 µs`** 克隆 / **`445.9 µs`** 全世界 Blake3 | **519.4× 克隆提速** |
| **四版本存储去重与 Web 首屏流式下载** | `3,547.7 MiB` 原始四版本 | 去重 `1,838 MiB` → 首屏 **`~42 MiB`** / `ra2↔roc` **`~2.4 MiB`** | **84.5× 首屏 / 185× 切版** |
| **跨架构位级确定性**（Win64 == macOS ARM64 == Wasm32） | 易受浮点/编译器漂移 | **12/12 摘要位级全等**（`BLAKE3-256` 逐位一致） | **100% 跨端联机兼容** |

## Lua 5.4 原生战役、热重载与动态扩展

引擎内置无特权纯 Rust `piccolo 0.3.3` Lua 5.4 沙箱（只读 `_ENV`、Fuel 指令计费与堆上限约束）。所有原版与心灵终结战役 `.MAP` 触发器经分块转译器（`<= 64` 触发器/块）自动编译为事件驱动 Lua 脚本，配合 Rust 侧事件订阅桶将 2,966 触发器大图的调度开销从 `2,302.7 µs/tick` 降至 **`15.8 µs/tick`**（**146.2×**）。

创作者无需重新编译引擎，即可直接用纯 Lua 定义新单位、武器、道具箱与超武，并在对局中以 **`132.1 µs`** 帧边界热重载即时生效（所有活体单位句柄与 POD 黑板状态 100% 保留）：

```lua
-- mods/prism_titan/init.lua —— 零 Rust 重编译定义新单位与自定义战斗钩子
ra.define_unit("mod:prism_titan", {
  name = "光棱泰坦",
  cost = 2200,
  strength = 600,
  armor = "heavy",
  locomotor = "drive",
  weapon = "mod:prism_beam_mk2",
  on_fire = function(ctx, self_id, target_id)
    local charge = ctx.entity_var_get(self_id, "prism_charge") + 1
    ctx.entity_var_set(self_id, "prism_charge", charge % 3)
    if charge >= 3 then
      ctx.spawn_split_beams(target_id, 4, 45)
    end
  end,
})
```

第三方角色/单位/战役包可通过 Ed25519 签名 `pack.json` + CAS `blobs/<sha256>` 从网络流式拉取，在浏览器端通过 `Module.mountRemotePack(manifestUrl)` 或桌面端 `--mount-pack <URL|DIR>` 经四重安全校验后热挂载入当前对局。

### 渲染路径现状：双轨呈现

| 路径 | 状态 | 说明 |
| --- | --- | --- |
| **自适应 RGBA8 软件帧缓冲**（`ra_render_rgba`） | **Web 默认在线路径** | `ra-render` 脏区块地形缓存 + 零分配精灵缓存在 Wasm 内光栅，`web/ra_loader.js` 以 WebGL2 纹理整帧呈现（不可用时回退 Canvas2D）。 |
| **`16 B SpriteInstance` + R8 调色板 LUT 3-Pass 实例化管线** | 已实现，未接入 Web 默认呈现 | `ra-render` 已含批处理器、着色器与无头 `wgpu` 管线；`ra-wasm` 同帧导出 `ra_sprite_instances_ptr` / `ra_sprite_instances_count`，供 WebGPU/WebGL2 实例化 Pass 直接绑定，浏览器端消费尚在迭代中。 |

## 安装与本地资源准备

### 1. 基础环境要求

- **Git**、**Rust 工具链**（含 `rustfmt`、`clippy` 与 `wasm32-unknown-unknown` 目标）
- **Python 3.12+**（治理校验、资产打包与本地开发服务）与 **Node.js 24+**（Web/Wasm 无头测试与联机中继）
- **浏览器**：推荐安装并配置 [`ego-browser`](https://github.com/citrolabs/ego-lite) 用于端到端联调；现代支持 WebGPU 或 WebGL2 的桌面浏览器均可运行
- **Linux 桌面端额外依赖**：构建音频后端 `cpal` 需安装 ALSA 开发库（Ubuntu：`sudo apt-get install libasound2-dev`）

```bash
git clone https://github.com/occcat/red-alert-web.git
cd red-alert-web
rustup target add wasm32-unknown-unknown
```

### 2. 准备本地四版本资源

将您合法拥有的游戏副本放入仓库根目录的 `resources/`（已被 `.gitignore` 永久忽略，绝不会入库），或通过 `export RA_RESOURCES="/path/to/resources"` 指定外部路径。详细文件清单、叠加规则与 CAS 打包规范见 **[docs/resources.md](docs/resources.md)**：

```text
resources/
├── ra2-vanilla/          # 1. 红警原版 (RA2 v1.006)
├── republic-of-china/    # 2. 共和国之辉 (纯数据覆写或独立包)
├── yuris-revenge/        # 3. 尤里的复仇 (YR v1.001)
└── mental-omega/         # 4. 心灵终结 (MO 3.3.6，含 expandmo95..99.mix / MapsMO / INI)
```

## 快速上手与四版本切换

### 构建并启动本地服务

```bash
# 1. 打包四版本资产到被忽略的 dist/（需已按 docs/resources.md 准备 resources/；--boot-only 仅生成启动包，更快）
python3 tools/build_assets.py --dist dist --boot-only

# 2. 编译 Wasm 并把 index.html / ra_loader.js / online.js 同步进 dist/
python3 tools/build_engine.py --release

# 3. 启动本地静态服务（默认端口 18770，支持 HTTP 206 Range）
python3 tools/server.py
# 端口被占用时指定其他端口与可选 dist 目录：python3 tools/server.py <port> [dist_dir]
```

没有 `resources/` 时同样可以编译运行：引擎会回退到内置的 `96×96` 合成战场（见下文），用于验证操作与渲染。

> [!NOTE]
> 默认端口 `18770` 避开了同机兄弟项目 `lf2-web` 占用的 `18765`。

### Web 端即开即玩与同标签页热切版

启动本地服务后，通过浏览器访问不同入口即可直达对应版本，亦可在页面内一键切换（共享 CAS 资产零重复下载，增量挂载目标版本）：

| 版本 | Web 直达入口 | 64 位原生客户端启动参数 | 配套侧边栏体验 |
| --- | --- | --- | --- |
| **红警原版** | `http://127.0.0.1:18770/?edition=ra2` | `ra-desktop --edition ra2` | 盟苏阵营科技树 / 单位图鉴速查、经典键位预设 |
| **共和国之辉** | `http://127.0.0.1:18770/?edition=roc` | `ra-desktop --edition roc` | 中国阵营专属单位图鉴与原版差异高亮 |
| **尤里的复仇** | `http://127.0.0.1:18770/?edition=yr` | `ra-desktop --edition yr` | 尤里阵营科技树、音频混音电平与输出设备切换 |
| **心灵终结** | `http://127.0.0.1:18770/?edition=mo` | `ra-desktop --edition mo` | 六阵营科技树、135 超武速查、寻路/触发器调试浮层 |

原生客户端默认为无头模式；需要窗口时以 `gui` feature 构建（`python3 tools/build_engine.py --desktop --desktop-gui`），并可追加 `--resources <DIR>`、`--width` / `--height`、`--backend auto|dx12|vulkan|metal` 等参数（`ra-desktop --help` 查看全部）。

### 操作与玩法速览

- **键位预设**：默认启用无冲突的 **现代 WASD 镜头预设**——`WASD` / `方向键` 按住即连续平滑推屏，`X` 停止、`F` 部署、`Q` 攻击移动、`Esc` 取消放置 / 攻击移动并清空选择，`F9` 一键切换「专注战场模式」（折叠外围状态与侧栏以最大化视野）；可随时在页面内切换为 `经典红警` 或 `便携` 预设。
- **交互式建筑选址与操控**：侧边栏建造就绪后点击建筑图标，战场上会跟随光标显示 `fw×fh` 绿/红网格放置预览（绿色可放、红色被阻挡或超出范围），**左键**定点落子，**右键**或 `Esc` 取消；单击选中己方建筑后，可**右键空地设置工厂集结点**，并使用侧栏按钮**维修**或**变卖**。
- **选择**：单击点选单位或建筑；拖拽框选（≥ 6 px）优先选中可移动作战单位，框内没有可移动单位时才选中建筑。
- **真实地图与合成回退**：挂载本地 `resources/` 打包出的资产后，遭遇战与战役会优先加载当前版本的真实地图与战役触发器；零资源环境（含 CI 与契约测试）自动回退到 `96×96` 双桥合成战术地图，双方基地相距约 35 格以上。

## 分级测试与手动 CI

本项目严格评估测试的**时间、计算、下载与人工成本**，建立了 **L0（<3s 静态治理）→ L1（合成单测）→ L2（跨端构建与微基准）→ L2.5（四版本真资产与 149+ 关黄金轨迹）→ L3（`ego-browser` 端到端）** 的分级体系，并支持通过 **`magpie` WeCanRemote** 将重型 Windows 64 位原生编译（实测提速 **29×**）、DX12/Vulkan 双适配器 GPU 回归、多 GB 资产 CAS 打包与原版 Win32 对照轨迹采集卸载至远程游戏电脑执行。完整说明见 **[docs/testing.md](docs/testing.md)** 与 **[docs/workflow.md](docs/workflow.md)**。

仓库 [.github/workflows/ci.yml](.github/workflows/ci.yml) **仅配置 `workflow_dispatch` 手动触发**，推送、PR 与定时任务均不会自动运行 CI：

```bash
# 默认：L0 忽略规则/版权扩展名/工作流/链接校验 + Rust 工作区 lint、单元测试与桌面端
gh workflow run ci.yml --ref main

# 改动 Wasm ABI、渲染管线或加载器时追加纯 Rust Wasm 构建校验
gh workflow run ci.yml --ref main -f build_wasm=true

# 改动平台差异或工具链时开启 Ubuntu / macOS / Windows 三平台矩阵
gh workflow run ci.yml --ref main -f os_matrix=true
```

## 目录结构与 M0–M8 路线图

```text
red-alert-web/
├── AGENTS.md                        # 精炼协作约定（渐进式披露入口）
├── README.md                        # 项目总览与快速上手
├── Cargo.toml / Cargo.lock          # 15-Crate 纯 Rust 工作区
├── rust-toolchain.toml / clippy.toml / .cargo/   # 固定工具链、lint 与 wasm32 构建配置
├── .gitignore                       # 严格屏蔽 .worktree/、resources/、dist/、target/ 及版权扩展名
├── .git-blame-ignore-revs           # 纯格式化提交忽略清单
├── .github/
│   ├── pull_request_template.md     # 中文五段式 PR 正文模板
│   └── workflows/ci.yml             # 仅 workflow_dispatch 手动触发 CI
├── docs/
│   ├── architecture.md              # 15-Crate 纯 Rust 架构、实测基准与渲染现状
│   ├── workflow.md                  # .worktree 查重、多行提交、合并核验与彻底清理指南
│   ├── testing.md                   # L0–L3 成本评估分级测试计划与 WeCanRemote 卸载方案
│   ├── resources.md                 # 四版本本地资源准备、CAS 去重与远程包四重安全规范
│   └── assets/banner.svg            # 战术等距主题横幅
├── crates/                          # 15 个纯 Rust 引擎、Wasm 与原生客户端 Crate
├── web/                             # 零依赖 ra_loader.js、online.js 与四版本热切网页壳
├── tools/                           # build_assets.py / build_engine.py / build_pack.py / server.py
├── tests/                           # 资产打包 Python 测试与 Wasm 契约 Node 测试
├── relay/                           # Node 联机房间中继
├── mods/                            # 纯 Lua 示例模组
├── start-web.cmd                    # Windows 一键启动本地服务
└── resources/                       # [仅本机，已忽略] 用户自备四版本游戏资源目录
```

| 阶段 | 状态 | 垂直切片交付目标（Web 端 + Win/macOS/Linux 64 位原生同步可玩） |
| :---: | :---: | --- |
| **M0** | 已落地 | 仓库治理、15-Crate 工作区、三架构位级确定性内核、手动 CI 与 WeCanRemote 混合验证管线 |
| **M1** | 已落地，持续迭代 | 四版本 `ra-formats` + `ra-cas` 解包、`?edition=ra2\|roc\|yr\|mo` 同标签页热切、CSF 文本与配乐播放 |
| **M2** | 部分落地 | `ra-render` 软件光栅（Web 默认）与 `SpriteInstance` / R8 LUT 3-Pass 管线已实现；浏览器端 GPU 实例化 Pass 直通与 120/240 Hz 插值仍在迭代 |
| **M3** | 已落地，持续迭代 | `ra-path` 分层空间位集 + HPA\*/Flow-Field、`ra-sim` 11 种 Locomotor、框选编队与战争迷雾；跨桥寻路与拥堵绕行持续修复 |
| **M4** | 已落地，持续迭代 | `ra-ini` 规则、6 工厂经济、侧边栏/雷达与遭遇战回路；建造节奏与 AI 进攻波次持续校准 |
| **M5** | 已落地，持续迭代 | 尤里的复仇与心灵终结的 Ares/Phobos 核心机制（6 阵营、135 超武、200+ 护甲）逐项原生实现 |
| **M6** | 已落地，持续迭代 | 分块 INI→Lua 5.4 战役转译、事件订阅桶与黄金轨迹回归；真实地图/战役地图加载接入持续推进，过场视频桥接待完善 |
| **M7** | 已落地 | `132 µs` 帧边界热重载、纯 Lua 单位/道具/超武 DSL、Ed25519 四重安全远程包挂载与科技树图鉴 |
| **M8** | 骨架已合入 | `ra-net` 命令帧同步/快照回滚/录像、`relay/` 房间中继与 `web/online.js`；跨平台 2–8 人联机、键位无障碍与 v1.0 发布尚未完成 |

## 致谢与免责声明

本项目为社区驱动的开源跨平台引擎重制与研究工程，致谢 Westwood Studios 打造的《Command & Conquer: Red Alert 2》及《Yuri's Revenge》经典系列、Mental Omega 团队及共和国之辉社区创作者，以及 Rust / WebAssembly / `wgpu` / `piccolo` 开源生态。

*Command & Conquer*、*Red Alert 2*、*Yuri's Revenge* 及各社区扩展包的名称、美术、音频、视频与关卡数据均归各自权利人所有。本项目不包含任何版权资源，请用户自行使用合法拥有的正版/授权副本并遵守相关使用与分发条款。
