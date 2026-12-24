# Red Alert Web 系统架构与 15-Crate 工程蓝图

[返回 README](../README.md) · [协作约定](../AGENTS.md) · [本地资源规范](resources.md) · [分级测试计划](testing.md)

本文档沉淀 Red Alert Web 的纯 Rust 64 位双端引擎架构、15-Crate 依赖拓扑、四版本兼容机制、`--release` 实测性能账本与渲染路径现状、Lua 5.4 战役/热重载/动态扩展体系，以及 M0–M8 垂直切片路线图。工作区 15 个 Crate、`web/ra_loader.js` 与 `tools/build_assets.py` 已合入主干并可运行；标注“设计值”的条目表示已实现但尚未接入默认在线路径。

## 1. 核心设计铁律

1. **100% 纯 Rust、零外部 C/C++ 工具链**：彻底消除 C/C++、Emscripten、SDL2 与 `wasm-bindgen` 依赖。全部业务与库 Crate 强制开启 `#![forbid(unsafe_code)]`，仅在 `ra-wasm-rng`（零导入 `getrandom` 垫片）与 `ra-wasm`（`extern "C"` FFI 边界）的极小隔离面内使用经审计的 `unsafe`。
2. **原生三端 + Web 双端同源**：单一 Cargo Workspace 同时编译 **Windows / macOS / Linux 64 位原生客户端**（`winit 0.30` + `wgpu 30` DX12/Vulkan/Metal + `cpal 0.18` WASAPI/CoreAudio/ALSA）与 **WebAssembly 网页端**（`wasm32-unknown-unknown` + 零依赖经典 IIFE 加载器 `web/ra_loader.js`：当前默认将 Wasm 内软件光栅的 RGBA8 帧缓冲以 WebGL2 纹理呈现（不可用时回退 Canvas2D） + 128 帧 `AudioWorklet` + IndexedDB `ra-cas-v1`）。原生端 `wgpu 30` DX12/Vulkan/Metal 呈现路径位于 `ra-desktop` 的 `gui` feature 之下；WebGPU/WebGL2 实例化管线的浏览器端直通见[第 3 节](#31-渲染路径现状双轨呈现)。
3. **跨架构位级确定性（Bit-Parity）**：模拟内核全面禁用跨平台不确定的浮点路径与无序哈希迭代，采用 `i32` 整数 Lepton（`256 leptons/cell`）、`I32F32` 定点数、整型三角查表与 250 项原版 `Random2Class` 确定性伪随机数生成器。实测 **`x86_64-pc-windows-msvc` == `aarch64-apple-darwin` == `wasm32-unknown-unknown`** 在 10,000 单位 × 1,000 Tick 下达成 **12/12 摘要位级全等**（`BLAKE3-256`、`FNV-1a 64`、伤害与重生计数完全一致），确保 Windows/macOS/Linux 与浏览器跨端混房帧同步零漂移。
4. **单引擎统一兼容四大版本，零 32 位 DLL 注入**：实测表明 `game.exe`（RA2 1.006）与 `gamemd.exe`（YR 1.001）共享相同的 15 个 Win32 DLL 导入与 11 个 Locomotor CLSID，代码段仅增长 7.7%；共和国之辉是零 DLL 钩子的纯数据覆写层；心灵终结 3.3.6 的 1,547 处 32 位 Syringe/DLL 补丁（`Ares.dll` 1,448 钩子 + 99 处辅助补丁）则由纯 Rust 规则内核与 Lua 5.4 脚本层原生替代。
5. **垂直切片持续可玩**：每个里程碑（M1–M8）均在 Web 端（同标签页 `?edition=ra2|roc|yr|mo` 热切版）与 64 位原生端同步交付可运行、可游玩的切片，绝不拖延至收尾才接通双端。

## 2. 15-Crate 工作区依赖拓扑

```mermaid
flowchart TB
    subgraph Foundation["基础与确定性核心层（no_std + alloc / 零 OS 耦合）"]
        WRNG["ra-wasm-rng (wasm32 零导入 getrandom)"]
        CORE["ra-core (Lepton/I32F32/WestwoodRng/VFS/BLAKE3)"]
    end

    subgraph Assets["资产解码、去重与规则层"]
        FMT["ra-formats (MIX/PAL/SHP/TMP/VXL/CSF/AUD/MAP)"]
        CAS["ra-cas (BLAKE3 CAS/差异清单/Ed25519 四重安全)"]
        INI["ra-ini (四版本规则继承/Ares $Include/200+ 护甲)"]
    end

    subgraph Simulation["确定性模拟与脚本层"]
        PATH["ra-path (8 KiB 通行位图/分层空间位集/HPA*+Flow-Field)"]
        SIM["ra-sim (64B SoA ECS/11 Locomotors/Ares 原生机制)"]
        LUA["ra-lua (piccolo Lua 5.4/分块战役转译/132µs 热重载)"]
    end

    subgraph Presentation["渲染、音频与联机层"]
        RND["ra-render (R8 LUT 3-Pass/双模 VXL/120-240Hz 插值)"]
        AUD["ra-audio (64 声道混音/EVA/8ms 回滚微淡出)"]
        NET["ra-net (命令帧同步/8-Tick 快照回滚/KB 级录像)"]
    end

    subgraph Shells["共享应用壳与多端交付层"]
        APP["ra-app (侧边栏/雷达/科技树图鉴/四版本热切)"]
        DESK["ra-desktop (Win/Mac/Linux 64 位原生客户端)"]
        WASM["ra-wasm (wasm32-unknown-unknown + ra_loader.js)"]
        QA["ra-qa (三架构位一致/149+ 战役回归/WeCanRemote CLI)"]
    end

    CORE --> WRNG
    FMT --> CORE
    CAS --> FMT
    INI --> FMT
    INI --> CAS
    PATH --> CORE
    SIM --> CORE
    SIM --> INI
    SIM --> PATH
    LUA --> CORE
    LUA --> SIM
    RND --> CORE
    RND --> FMT
    RND --> SIM
    AUD --> CORE
    AUD --> FMT
    NET --> CORE
    NET --> SIM
    APP --> CAS
    APP --> SIM
    APP --> LUA
    APP --> RND
    APP --> AUD
    APP --> NET
    DESK --> APP
    WASM --> APP
    QA --> CAS
    QA --> SIM
    QA --> LUA
    QA --> RND
    QA --> NET
```

### 各 Crate 核心职责

| Crate | 核心职责与关键设计 |
| --- | --- |
| `ra-wasm-rng` | 面向 `wasm32-unknown-unknown` 的零宿主导入 `getrandom`（0.2 + 0.4）确定性垫片。 |
| `ra-core` | `no_std`+`alloc` 基础类型：`CoordStruct`（`256 leptons/cell`、`LevelHeight=104`、`BridgeHeight=416`）、`I32F32` 定点数、整型 `SIN_LUT_256`/`atan2_dir256`、`GenerationalId(u64)`、原版 250 项 `WestwoodRng`（区分 `SimRng` 与 `VisualRng`）、`EditionId(Ra2\|Roc\|Yr\|Mo)`、大小写不敏感 POSIX `MemoryVfs` 与 `BLAKE3`/`Fnv1a64`。 |
| `ra-formats` | 纯 Rust 全格式解码：三代 `.MIX`（Classic TD/RoC `expand02.mix`、Plain、加密 `U320` RSA-319 + Blowfish ECB、XCC LMD，并强制隔离 MO `u32::MAX` 反 XCC 毒哨兵条目）、`.PAL` + 32 级光照 LUT、`.SHP` RLE-Zero 与留白裁剪、`.TMP` `60×30` 菱形瓦片与悬崖 Z 数据、`.VXL`+`.HVA`（32/64 方向图集烘焙 + `RG8UI` 3D 体素）、`.CSF` 按位取反 UTF-16LE CJK、`.PCX`、`.AUD`/`audio.idx`+`audio.bag` IMA-ADPCM 与 Delta-PCM、安全 `Format80/LCW` 与 `LZO1X`、`.MAP`/`.MPR`/`.MMX`/`.YRO`/`.YRM`、`.BIK` WebCodecs/AV1 桥接。 |
| `ra-cas` | 子文件级 BLAKE3/SHA-256 内容寻址存储、四版本差异清单（`dist/manifests/{ra2,roc,yr,mo}.json`）、Ed25519 签名 `pack.json` 与四重安全校验（路径净化 → 解压前哈希 → `Read::take` 防 `ruzstd`/`flate2` 炸弹 → `ra-lua` 预检）、纯 Rust HTTPS（`ureq`+`rustls-rustcrypto`）与 `ArcSwap<MountedAssetDb>`（`1.25 µs` RCU 原子挂载）。 |
| `ra-ini` | 四版本规则编译器（`rules`/`art`/`sound`/`ai`/`eva`/`theme`/`ui`）、Ares `[$Include]` 与 `[Sec]:[Base]` 继承链、动态 `ArmorTypeId(u16)`（支撑 MO 200+ 自定义护甲与 8,678 处 `Versus.*`）、6+ 阵营 `[Sides]`。 |
| `ra-path` | 8 KiB L1 通行位图、两级 64 位空间位集（`16×16` 宏格 + `32×32` 细格 `8×8` CSR 桶）、整数 HPA*（`MovementZones[13]`、桥梁/地面双层、步兵 5 子格）与可缓存 `64 KiB` 多单位共享流场（Flow-Field）。 |
| `ra-sim` | 64 字节缓存行对齐的冷热分离 SoA ECS（`49 B/实体`）、内联枚举 `LocomotorState`（覆盖全部 11 种 Locomotor + `PiggybackStack`，零 COM 虚表）、稀疏子管理器（心灵控制/奴隶矿场/子机/超时空/寄生/空袭/辐射）、原生 Ares/Phobos 机制（19 种超武处理器支撑 MO 135 个超武、`AttachEffect`、`Shield`、`EMP`、`Bounty`、`ReverseEngineering`、坦克碉堡/敞篷载具）、6 队列经济与事件订阅触发器分桶。 |
| `ra-lua` | 无特权 `piccolo 0.3.3` Lua 5.4 沙箱（只读空代理 `_ENV`/`ra`、Fuel 指令配额与堆内存上限）、可拷贝 POD 黑板（`EntityVars` `72 B`、`MissionVars` `>= 256` `i32` 局部变量与 `128` 全局变量）、**分块 INI→Lua 战役转译器**（`<= 64` 触发器/块，攻克 `piccolo` 单块 255 函数原型上限）、`HotReloadManager`（`132.1 µs` 帧边界原子切换）与声明式纯 Lua Mod DSL。 |
| `ra-render` | `16 B` 紧凑 `SpriteInstance`、`R8` 调色板索引 `Texture2DArray` + `RGBA8` 多调色板/阵营/32 级光照 LUT 着色器、双模 VXL（32/64 方向预烘焙车体图集 + 动态炮塔/倾斜 `RG8UI` 3D DDA Raymarching）、`16×16` 脏区块地形缓存、GPU 雷达小地图、带无头 `wgpu` 验证的 3-Pass 实例化渲染图，以及 15/30/60 Hz 逻辑 Tick 与 120/240 Hz 渲染子帧插值解耦。同时提供自适应分辨率 RGBA8 软件光栅（脏区块地形 + 零分配精灵缓存），当前为 Web 默认在线呈现源。 |
| `ra-audio` | 64 声道空间立体声混音器、`.AUD`/`.BAG`/WAV/Opus 配乐、EVA 语音队列与 `AudioRollbackTracker`（8 ms 余弦微淡出）。 |
| `ra-net` | RTS 确定性命令帧同步（覆盖全部 47 种 `EventType`，每帧约 `16–48 B` + 折叠 `BLAKE3` 校验）、可选 8-Tick（`48 µs`）快照回滚、联机房间 Mod 清单哈希对齐、UDP/WebSocket/WebRTC/WebTransport 传输与 KB 级 `.rarpl` 确定性录像。 |
| `ra-app` | 跨端共享运行时、经典侧边栏/雷达 HUD、实时阵营科技树与单位图鉴速查、四版本热切换调度（`ra2\|roc\|yr\|mo`）及 F 键/寻路/触发器调试浮层。 |
| `ra-desktop` | Windows / macOS / Linux 64 位原生客户端：`winit 0.30` + `wgpu 30`（DX12/Vulkan/Metal）+ `cpal 0.18`（128 帧 WASAPI/CoreAudio/ALSA）+ **按 OS 条件编译的 `notify 9`**（Windows `ReadDirectoryChangesW`、macOS `macos_kqueue`、Linux `inotify`）。 |
| `ra-wasm` | `wasm32-unknown-unknown` `cdylib` 与零依赖 `web/ra_loader.js`（当前在线路径：`ra_render_rgba` 帧缓冲 → WebGL2 纹理呈现，Canvas2D 兜底；同时导出 `ra_sprite_instances_ptr` / `ra_sprite_instances_count` 的 `SpriteInstance` 流供 GPU 实例化 Pass 绑定；128 帧 `AudioWorklet`、IndexedDB `ra-cas-v1`、`?edition=ra2\|roc\|yr\|mo` 与 `Module.evalLuaMod` / `Module.mountRemotePack`）。 |
| `ra-qa` | 三架构位级确定性校验器、149+ 真实战役任务黄金轨迹回归跑手、无头 `wgpu` 帧哈希验证与 `WeCanRemote` 批处理基准 CLI。 |

## 3. 性能实测账本与渲染现状

下表是 **`--release` 核心库与万级单位压测实测基线**，数据来自纯 Rust `--release` 原型在真实四版本资产（225 个 MIX / 62,263 子文件 / 3.55 GiB）与后期万级单位压测中的测量结果，逻辑帧速与原版保持一致。它衡量模拟、寻路、索敌、快照、去重与 `SpriteInstance` 渲染数据准备的能力上限，**不是**浏览器里一局真实遭遇战的帧耗时。当前典型遭遇战的在线帧耗时见[3.1 节](#31-渲染路径现状双轨呈现)。

| 优化维度 | 原版 32 位 C++ 风格基线 | 纯 Rust 64 位目标架构实测 | 实测提升倍数 | 关键机制 |
| --- | --- | --- | --- | --- |
| **后期混战稳态 Tick**（256×256, 10k 单位 + 5k 弹道） | `3,829.99 ms/tick` | **`0.92 ms/tick`**（`924.4 µs`） | **4,143.4×** | 64B 对齐 SoA ECS + 热冷分离 + 整数 Lepton |
| **10,000 单位全量索敌扫描**（命中数 `8,764 == 8,764`） | `5,927.0 ms` | **`2.45 ms`** | **2,415.3×** | 两级 64 位空间位集（`16×16` 宏 + `32×32` 细 CSR） |
| **2,000 单位群体移动寻路** | `2,492.9 ms` | **`1.73 ms`** 冷 / **`74.8 µs`** 缓存命中 | **1,442.7× / 33,331.5×** | 整数 HPA* + `64 KiB` 共享 Flow-Field 缓存 |
| **多核吞吐（Ryzen 7 9700X / Wasm32 V8）** | 单线程 32 位阻塞 | Win64 **`130.18 µs`** ST / **`41,655.9 ticks/s`** 16T；Wasm32 **`332.16 µs`** | 远超 60 Hz 预算 **50×+** | 确定性 SoA 内核零浮点漂移，Wasm 同样流畅 |
| **GPU 渲染 CPU 准备**（20,000 可见实体 @ 1080p，`ra-render` 无头基准） | `1,524.16 ms/frame`（`0.66 FPS`） | **`0.811 ms/frame`**（`810.6 µs`） | **1,880.3×** | `16 B` 实例缓冲 + O(N) 桶排 Y-Sort；仅覆盖实例数据准备，不含 GPU 执行耗时，且不是 Web 默认呈现路径 |
| **单帧 Draw Call 数量**（3-Pass 设计值） | `20,000` 次逐精灵软拷贝 | **`3` 次 Instanced Pass**（设计值） | **6,667× 减少** | R8 `Texture2DArray` + 32 级 LUT + 双模 VXL；管线已实现且有无头 `wgpu` 验证，浏览器端尚未作为默认呈现启用 |
| **活跃显存占用**（SHP 留白裁剪 73.7%–83.6%） | `9,600 MiB`（MO 全画幅 RGBA8 `42.29 GiB`） | **`57.5 MiB`**（MO 活跃 LRU R8 图集 `64 MiB`） | **166.9× – 676×** | R8 单字节索引（省 4×）+ 裁剪 + LRU 驻留 |
| **单实体内存与全状态快照克隆** | `1,174–2,296 B/实体`；克隆 `24,908 µs` | **`49.0 B/实体`**；克隆 **`48.0 µs`**；Blake3 **`445.9 µs`** | **24×–46× 内存 / 519.4× 克隆** | 紧凑 SoA 扁平数组替代虚函数堆指针图 |
| **四版本存储去重与 Web 首屏/切版体积** | 四版本原始 `3,547.7 MiB` | CAS 去重 `1,838.0 MiB` → Web 首屏 **`~42 MiB`**；`ra2↔roc` 热切 **`~2.4 MiB`** | **84.5× 首屏 / 185× 切版** | 子文件 BLAKE3 去重 + Zstd-19（`3.2×–7.0×`）+ Opus 48k（`7.0×`） |
| **大规模战役触发器调度**（2,966 触发器 MO 地图） | 逐帧轮询 `2,302.7 µs/tick` | 事件订阅桶 **`15.8 µs/tick`** | **146.2×** | Rust 侧事件桶路由 + 分块 `piccolo` Lua 5.4 执行 |

### 3.1 渲染路径现状：双轨呈现

渲染管线目前同时存在两条呈现轨道，文档与基准不得混用其口径：

| 轨道 | 状态 | 工作方式 | 实测指标 |
| --- | --- | --- | --- |
| **自适应分辨率 RGBA8 软件帧缓冲** | Web 默认在线路径 | `ra-wasm` 导出 `ra_render_rgba`，在 Wasm 内完成地形脏区块缓存（`16×16`）与零堆分配精灵缓存的光栅；`web/ra_loader.js` 读取 `ra_framebuffer_len` 后以 WebGL2 纹理上传整帧，不可用时回退 Canvas2D。视口分辨率随容器自适应。 | 典型遭遇战约 `1,260` 个可见精灵：中位数约 **`2 ms`**，P95 约 **`4 ms`**（CPU） |
| **`SpriteInstance` + R8 LUT 3-Pass 实例化管线** | 已实现，未接入 Web 默认呈现 | `ra-render` 已实现 `16 B SpriteInstance`、视锥裁剪 + 桶排 Y-Sort 批处理器、`R8` 调色板 LUT 着色器与无头 `wgpu` 管线；`ra-wasm` 在同一帧导出 `ra_sprite_instances_ptr` / `ra_sprite_instances_count`，可直接绑定到 WebGPU/WebGL2 实例化 Pass。 | 见上表 20,000 实体 `0.811 ms` 与 `3` 次 Draw Call（设计值，基准口径） |

后续工作是让 `web/ra_loader.js` 消费 `SpriteInstance` 流并用 WebGPU/WebGL2 实例化 Pass 替代软件帧缓冲作为默认呈现。在此之前，“`3` 次 GPU Instanced Pass”“零 CPU 光栅”只能理解为 `ra-render` 管线与基准的设计口径，不代表当前浏览器运行时行为。

## 4. Lua 5.4 原生战役、热重载与动态扩展设计

```mermaid
sequenceDiagram
    participant Map as "战役 .MAP / 用户 Mod (.lua)"
    participant Trans as "分块转译器 (<=64 trigs/chunk)"
    participant Sandbox as "piccolo Lua 5.4 沙箱 (只读 _ENV + Fuel/Heap)"
    participant Buckets as "Rust 事件订阅桶 + POD 黑板"
    participant Sim as "ra-sim 确定性世界 (Tick N -> N+1)"

    Map->>Trans: 解析 [Triggers]/[Tags]/[Teams]/[Scripts] 与 Ares 事件动作
    Trans->>Sandbox: 编译为分块 Lua 字节码并注册事件回调
    Sim->>Buckets: 帧内发生单位销毁/入区/计时器/变量变更
    Buckets->>Sandbox: 仅唤醒已订阅该事件的少量 Lua 触发闭包 (15.8 µs/tick)
    Sandbox->>Sim: 通过受控 API 下发刷兵/镜头/EVA/字幕/超武指令
    Note over Sim,Sandbox: 帧边界热重载 (132.1 µs)：保留 EntityVars(72B) / MissionVars(>=256 LocalVars) 与全部活体句柄，失败则事务回滚
```

- **100% 战役剧情还原**：在合成全特性测试（0/1/2 三种持久模式、关联 Tag、定时/入区/毁伤触发、EVA/CSF 字幕、镜头平移、空投、超时空传送、循环小队脚本）以及 **8/8 份真实心灵终结 3.3.6 大型合作地图**（`467` 条剧情事件）上达成 **100% 位级一致**（单帧 `38.4–150.2 µs`）。
- **零停机热重载（`132.1 µs`）**：所有持久化状态外置到确定性 `Copy` POD 黑板（`EntityVars` / `MissionVars`）与 `GenerationalId` 句柄；桌面端由 OS 条件编译的 `notify 9` 监听本地脚本，Web 端通过 `Module.evalLuaMod` 在 Tick 边界原子替换闭包，编译或沙箱校验报错时自动事务回滚，不掉线、不断档。
- **纯 Lua Mod DSL 与网络动态包流式挂载**：通过 `ra.define_unit` / `ra.define_infantry` / `ra.define_building` / `ra.define_weapon` / `ra.define_warhead` / `ra.define_crate` / `ra.define_superweapon` 零 Rust 重编译扩展新单位、道具与超武（实测回调仅 `1.38–3.99 µs`）；远程 Ed25519 签名 `pack.json` 经四重安全防线后台校验（`418.4 µs`）后，纯资产通过 `ArcSwap` 在 **`1.25 µs`** 内无锁挂载，含活体新单位包 **`115.3 µs`** 热接入当前对局。

## 5. 原生三端 + Web 同源与混合验证闭环

- **桌面端可移植性**：`ra-desktop` 针对 Windows（DX12 首选 + Vulkan 备选、WASAPI、`ReadDirectoryChangesW`）、macOS（Metal、CoreAudio、`macos_kqueue`）与 Linux（Vulkan、ALSA/PipeWire、`inotify`）按 OS 条件编译，规避跨平台监听后端硬编码。
- **Web 端即开即玩**：`ra-wasm` 编译为无 Emscripten、零依赖 `.wasm`，由 `web/ra_loader.js` 驱动 WebGL2 纹理呈现（Canvas2D 兜底）与 128 帧 `AudioWorklet`；WebGPU/WebGL2 实例化路径见 [3.1 节](#31-渲染路径现状双轨呈现)。四版本在同标签页内借助 IndexedDB `ra-cas-v1` 实现增量无感热切换。
- **混合验证闭环**：日常开发由本机承担 L0/L1、Wasm 快速验证与 `ego-browser` L3 联调；重型 Win64 编译、DX12/Vulkan 双适配器渲染回归、四版本多 GB CAS 打包、16 线程 149+ 关战役压测及原版 Win32 二进制黄金轨迹采集通过 `magpie` WeCanRemote 卸载至远程游戏电脑；Linux 64 位与发版矩阵由纯手动 `workflow_dispatch` CI 收口（详见[分级测试计划](testing.md)）。

## 6. M0–M8 垂直切片持续可玩路线图

每个里程碑均在 **Web 端 + 原生 64 位（Windows/macOS/Linux）** 同步交付可验证的可玩切片。当前状态：M0–M7 的核心骨架已合入主干并持续迭代（交互、寻路、AI 节奏、真实地图加载与 GPU 呈现直通），M8 仅有联机与录像骨架：

| 里程碑 | 垂直切片目标与交付物 |
| --- | --- |
| **M0 基建与治理** | 仓库规范、15-Crate 骨架、三架构位一致内核、纯手动 `workflow_dispatch` CI 与 Local Mac + WeCanRemote 混合验证管线。 |
| **M1 四版本解包与秒级热切** | 落地 `ra-formats` + `ra-cas`，支持 Web/桌面端 `?edition=ra2\|roc\|yr\|mo` 秒级无感热切换（`ra2↔roc` `~2.4 MiB`）、CSF 中文与 OST 播放。 |
| **M2 百倍级 GPU 地图与体素渲染** | `ra-render` 3-Pass `R8` LUT + 双模 VXL 管线、`SpriteInstance` 批处理器与无头 `wgpu` 验证已实现，Web 默认在线路径为自适应 RGBA8 软件帧缓冲；待完成：浏览器端 WebGPU/WebGL2 实例化 Pass 直通与 120/240 Hz 插值地图浏览器（目标覆盖全部 931 张真实地图）。 |
| **M3 确定性 ECS、寻路与 11 种运动器** | 落地 `ra-path` 分层空间位集 + HPA*/Flow-Field 与 `ra-sim` 11 种 Locomotor、框选编队与战争迷雾（万级单位 `< 1 ms/tick`）。 |
| **M4 原版与共和国之辉遭遇战闭环** | 落地 `ra-ini`、采矿/电力/6 工厂队列、侧边栏/GPU 雷达与完整战斗循环，实现 **红警原版（`ra2`）与共和国之辉（`roc`）** 双端完整遭遇战可玩。 |
| **M5 尤里的复仇与心灵终结全机制** | 原生实现 **尤里的复仇（`yr`）与心灵终结 3.3.6（`mo`）** 核心及 Ares/Phobos 语义（6 阵营、心灵控制、奴隶矿场、碉堡、135 超武、200+ 护甲、`AttachEffect`、`Shield`）。 |
| **M6 Lua 5.4 战役转译与 149+ 关剧情还原** | 落地分块 INI→Lua 转译器、事件订阅桶（`>= 256` LocalVars）、小队 AI 虚拟机、`.bik`→WebCodecs/AV1 过场与四版本 149+ 关黄金轨迹回归。 |
| **M7 热重载、纯 Lua 扩展与远程 Mod 流式加载** | 交付 `132 µs` 帧边界热重载、纯 Lua 单位/武器/道具/超武 DSL、Ed25519 四重安全远程包流式挂载（`1.25 µs` `ArcSwap`）与网页实时科技树图鉴。 |
| **M8 跨平台联机、录像与 v1.0 发布** | 交付 Windows/macOS/Linux/Web 跨平台 2–8 人命令帧同步 + 可选 8-Tick 快照回滚、KB 级 `.rarpl` 录像、键位无障碍预设与 v1.0 正式发布。 |
