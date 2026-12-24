# 分级测试计划与手动 CI

[返回协作约定](../AGENTS.md) · [工作流指南](workflow.md) · [本地资源规范](resources.md) · [架构设计](architecture.md)

设计任何测试套件或修改代码前，必须先确认本次改动会影响哪些层次，评估**时间、计算、下载与人工成本**，再选择能可靠覆盖风险的最低测试级别。改动跨越多层时按级别叠加执行。下表时间为常规开发机与 GitHub 托管运行器上的参考值，受网络状况、Rust 编译缓存和本地资源规模影响。

## 分级矩阵与成本评估

| 级别 | 适用改动范围 | 核心验证内容 | 时间成本 | 计算与内存成本 | 下载与存储成本 | 人工成本 |
| --- | --- | --- | --- | --- | --- | --- |
| **L0 静态与治理检查** | 文档、忽略规则、工作流、所有提交 | 暂存差异与空白检查、`.gitignore` 安全探针、禁止入库版权扩展名扫描、Markdown 相对链接与结构校验、工作流仅手动触发校验、`cargo fmt --check` | `< 3 秒` | 极低 CPU，`< 100 MiB` 内存 | 零下载、零本地资源 | 零人工 |
| **L1 合成单元与静态分析** | 核心 Rust Crate（资产解码、INI、ECS、寻路、Lua 沙箱、网络协议）、脚本、CI | 原生与 `wasm32-unknown-unknown` 双目标 `cargo clippy -D warnings`、`cargo test --workspace`（纯内存合成 MIX/SHP/TMP/VXL/CSF/INI/战役触发器/热重载/CAS 安全测试） | 增量 `5–15 秒`（冷启动 `30–60 秒`） | 中低 CPU，`< 800 MiB` 内存 | 首次拉取纯 Rust crate 依赖约 `20–50 MiB`，零游戏资源 | 零人工 |
| **L2 跨端构建与性能基准** | Wasm ABI、渲染管线、桌面端入口、构建脚本、性能优化 | 64 位原生端与 `wasm32-unknown-unknown` Release 产物构建、Wasm 导入导出契约校验、`--release` 微基准（万级单位模拟 Tick、GPU 实例准备、CAS 去重吞吐与内存账本） | 增量 `10–25 秒`（全量 LTO `40–90 秒`） | 中高 CPU，`< 1.5 GiB` 内存 | 首次安装 `wasm32-unknown-unknown` 约 `30 MiB`，零游戏资源 | 低人工（核对指标不退化） |
| **L2.5 本地真资产与确定性回归** | 格式解析、四版本规则继承、战役转译、AI、联机帧同步 | 基于本机 `resources/` 的四版本真实 MIX/INI/CSF 扫描、战役 Trigger-to-Lua 黄金轨迹确定性回放、多实例命令帧同步 Blake3 状态摘要比对 | 抽样 `10–30 秒`；全四版本矩阵 `2–8 分钟` | 高 CPU（可多核并行），`1–2 GiB` 内存 | 零外网下载；依赖本机已备 `resources/`（约 `5–12 GiB`） | 低人工（复核异常与差异日志） |
| **L3 `ego-browser` 与真机端到端** | 网页加载器、四版本切换、WebGPU/WebGL2 渲染、WebAudio、热重载、远程 Mod 挂载、键位/无障碍 | 启动本地服务，统一使用 `ego-browser` 实测完整页面加载、四版本切换、战役开局、Lua 热重载、音频输出与桌面端真机交互 | `8–15 分钟` | 中高 CPU/GPU，浏览器与原生渲染进程并行 | 仅访问本机回环地址，零外网下载 | 中人工（视觉观感、手感与截图核验） |

## L0：静态与治理检查

每次提交前在对应 worktree 内必跑。工作区已包含完整 `Cargo.toml`（15 个 Crate）、`web/ra_loader.js` 与 `tools/`，纯文档或治理改动只需运行下面的治理与安全校验：

```bash
# 1. 暂存区空白与忽略规则防泄露检查
git diff --cached --check
git ls-files --cached --ignored --exclude-standard
for p in .worktree/probe resources/ resources/ra2-vanilla/ra2.mix dist/ target/ ra2.mix audio.bag gamemd.exe Ares.dll .env; do
  git check-ignore -q "$p" || echo "UNIGNORED: $p"
done

# 2. 检查已跟踪文件不含任何禁止入库的版权资产、二进制或压缩包扩展名
! git ls-files | grep -iE '\.(mix|bag|idx|bik|vqa|shp|vxl|hva|tmp|pal|csf|aud|mpr|yrm|mmx|yro|sav|exe|dll|wasm|zip|rar|7z|iso)$'

# 3. 确认全部工作流仅包含 workflow_dispatch 手动触发器
python3 - <<'PY'
import pathlib, re, sys
for wf in sorted(pathlib.Path(".github/workflows").glob("*.y*ml")):
    text = wf.read_text(encoding="utf-8")
    on_block = re.search(r"^on:\s*\n((?:[ \t]+.*\n?)*)", text, re.M)
    assert on_block, f"{wf}: 缺少 on: 配置"
    triggers = re.findall(r"^  ([a-zA-Z0-9_-]+):", on_block.group(1), re.M)
    assert triggers == ["workflow_dispatch"], f"{wf}: 非法触发器 {triggers}"
print("Workflow trigger check passed.")
PY

# 4. 校验文档相对链接完整有效
python3 - <<'PY'
import pathlib, re, sys
link_re = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
errors = []
for md in sorted(list(pathlib.Path(".").glob("*.md")) + list(pathlib.Path("docs").glob("*.md"))):
    in_fence = False
    for lineno, line in enumerate(md.read_text(encoding="utf-8").splitlines(), 1):
        if line.strip().startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        for target in link_re.findall(line):
            if target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            rel = target.split("#", 1)[0]
            if not rel:
                continue
            resolved = (md.parent / rel).resolve()
            if not resolved.exists():
                errors.append(f"{md}:{lineno} -> {target}")
if errors:
    print("Broken relative links:\n" + "\n".join(errors), file=sys.stderr)
    sys.exit(1)
print("Markdown link check passed.")
PY
```

涵盖 Rust 代码的提交还需同步执行排版检查：

```bash
cargo fmt --all -- --check
```

## L1：合成单元与双目标静态分析

工作区 `Cargo.toml` 包含 15 个纯 Rust Crate，L1 在零本地版权资产的前提下验证全部纯 Rust 逻辑。所有二进制格式、战役触发器、热重载与远程 CAS 包测试用例均在临时目录或内存中动态合成，确保任意 CI 与新克隆环境开箱可测：

```bash
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p ra-wasm --target wasm32-unknown-unknown --locked -- -D warnings
cargo test --workspace --locked

# 工具链与 Web 契约（全部合成数据，零版权资产）
python3 -m compileall -q tools
python3 -m unittest discover -s tests -p 'test_*.py'
node --test tests/web_contract.test.cjs   # 需先执行 python3 tools/build_engine.py --release --qa（或 --release）生成 Wasm
```

要求全部 `clippy` 零告警，且原生与 `wasm32-unknown-unknown` 双目标共享同一套确定性核心测试。在 Linux 构建桌面端音频后端（`cpal`）时，需预先安装 ALSA 开发头文件（如 Ubuntu 的 `libasound2-dev`）。

## L2：跨端构建、Wasm 契约与性能基线

改动 Wasm 导出接口、渲染管线、ECS 内存布局或构建脚本时执行：

1. 使用 `--release` 编译 `ra-wasm`（`wasm32-unknown-unknown`）与 `ra-desktop`（64 位原生目标），核对零 C/C++/Emscripten 依赖与 Wasm 导入导出符号表。
2. 运行 `--release` 性能微基准，核对以下核心红线不发生退化：
   - 256×256 地图、10,000 单位 + 5,000 弹道场景下，确定性 SoA ECS + 分层位图索敌 + HPA*/Flow-Field 寻路每 Tick 耗时保持远优于传统虚函数基线（目标 ≥ 100× 加速）。
   - 20,000 可见图元的 `SpriteInstance` 实例缓冲准备（`ra-render` 无头基准）保持微秒级且单帧 Draw Call 设计值稳定在常数级。该指标不等于 Web 默认软件帧缓冲路径的帧耗时。
   - Web 默认呈现路径（`ra_render_rgba` 自适应 RGBA8 帧缓冲）在约 `1,260` 个可见精灵的典型遭遇战场景下保持中位数约 `2 ms`、P95 约 `4 ms`，不得退化。
   - 全世界状态 Blake3 校验与 POD 快照克隆耗时满足帧同步/热重载预算。

## L2.5：本地四版本真资产与战役回归（仅本机）

绝不在公共 CI 上执行，仅在本地已按[本地资源规范](resources.md)准备好 `resources/` 后执行：

1. **四版本资产解析回归**：依次扫描 `ra2-vanilla`、`republic-of-china`、`yuris-revenge`、`mental-omega` 的真实 `.mix`、`.ini`、`.csf`、`.shp`、`.vxl`、`.tmp`、`.bag` 与 `.map`，核对零崩溃、解析吞吐量与跨版本 CAS 去重率。
2. **战役剧情 100% 黄金轨迹校验**：将真实单人/合作战役任务 INI 转译为纯 Lua 5.4 脚本，在无头确定性模拟器中按脚本触发序列推进，校验触发器持久模式（0/1/2）、小队脚本状态、EVA/字幕事件流及胜负判定与黄金轨迹位级一致。
3. **联机确定性回归**：使用双端/多端无头实例回放同一输入指令流，校验每 Tick 的 Blake3 世界状态哈希完全一致，零跨端漂移。

## L3：`ego-browser` 与真机端到端验证（仅本机）

涉及页面加载器、四版本切换、WebGPU/WebGL2 渲染、WebAudio、热重载或交互体验时：

1. 启动本地回环静态与开发服务（`python3 tools/server.py`，默认端口 `18770`；被占用时用 `python3 tools/server.py <port>` 指定其他端口），使用 `ego-browser` 打开 `http://127.0.0.1:18770/`，记录浏览器版本、呈现后端（WebGL2 或 Canvas2D 回退）与初始控制台状态（要求零未捕获异常）。
2. 通过左侧栏一键切版及 URL 参数依次验证 **`?edition=ra2`（红警原版）→ `?edition=roc`（共和国之辉）→ `?edition=yr`（尤里的复仇）→ `?edition=mo`（心灵终结）**，确认共享 CAS 资产零重复下载、增量挂载秒级切换至目标版本主界面，并核对配套侧边栏的阵营科技树/单位图鉴速查、快捷键预设、音频混音控制与碰撞/寻路/触发器调试开关工作正常。
3. 验证战役开局过场/字幕/EVA 语音、框选与微操响应、默认 WASD 镜头预设的按住连续推屏与 `X`/`F`/`Q`/`Esc`、建筑绿/红网格放置预览（左键落子、右键/`Esc` 取消）、建筑点选后的集结点/维修/变卖、帧边界修改 Lua 脚本热重载不掉线，以及通过 `pack.json` 动态挂载远程 Mod 单位包。同时核对窗口缩放后鼠标点击位置与画面像素对齐（无黑边偏移）。挂载本地真实资产时确认加载的是真实地图，零资源时确认回退到 `96×96` 合成战场。
4. 涉及桌面端改动时同步在 64 位原生客户端（macOS Metal 本机、Windows DX12/Vulkan 远程游戏电脑）核对窗口缩放、高刷渲染插值（120/240Hz）与音频设备切换。
5. 关闭本地服务，仅在 PR 中记录脱敏后的验证结论与必要指标，不上传版权截图原始包或本机敏感路径。

## 远程 WeCanRemote 卸载验证

本机开发机（如 Apple Silicon Mac，剩余磁盘紧张且缺少 Windows MSVC/DX12/WoW64 环境）不适合长期承担多 GB 资产全量重打包、Windows 64 位 Release 全量编译与原版 Win32 二进制对照实验。借助 `magpie` MCP 下的 **WeCanRemote 远程游戏电脑**（实测规格：Windows 11 Pro x64 / AMD Ryzen 7 9700X 8C16T AVX-512 / 32 GiB DDR5 / AMD Radeon RX 9070 XT 16 GB DX12 Feature Level 12\_2 + Vulkan 1.4.367 + Radeon iGPU 双适配器 / `C:\` 空闲 300+ GB / VS2022 MSVC + Rust 工具链），采用「本机轻量开发 + 远程重型验证 + 手动 CI 收口」三层分工：

| 宿主机 | 承担测试级别与核心任务 | 成本与效率收益 |
| --- | --- | --- |
| **本机 Mac** | L0 静态治理、L1 轻量纯 Rust 单测与 `clippy`、`wasm32` 快速编译、`ego-browser` L3 网页/四版本切版联调、macOS Metal 桌面端冒烟 | 保持本地磁盘轻盈，低延迟交互反馈 |
| **远程 `游戏电脑`（WeCanRemote）** | L2 `x86_64-pc-windows-msvc` 原生编译 + `wgpu` DX12/Vulkan 双适配器离屏渲染回归；L2.5 四版本多 GB 资产 CAS + Zstd-19 打包、16 线程 149+ 关战役压测、三架构 BLAKE3 位一致核对、原版 Win32 `game.exe`/`gamemd.exe`/`Ares.dll`（WoW64）黄金轨迹采集 | 实测冷编译提速约 `29×`（高负载本机 `85.3s` → 远程 `2.65s`），16 线程 LCW 解压达 `33.45 GiB/s`、10,000 单位模拟达 `41,655 ticks/s`，零 CI 运行器配额消耗 |
| **手动 CI（GitHub Actions）** | `ubuntu-24.04` Linux 64 位桌面端校验、发布前 `os_matrix` 三端最终核验与 `build_wasm` 契约复核 | 仅在里程碑收口手动触发，杜绝常规提交浪费配额 |

### 远程执行约束与操作规范

1. **隔离工作区**：远程验证统一使用独立克隆目录 `%USERPROFILE%\red-alert-web-lab`（四版本参考资源存放于独立目录，绝不污染系统目录或提交入库）。
2. **三架构位级一致性对账**：Windows 64 位（`x86_64-pc-windows-msvc`）、macOS ARM64（`aarch64-apple-darwin`）与浏览器（`wasm32-unknown-unknown`）已实测在 10,000 SoA 单位 × 1,000 Tick 场景下达成 12/12 摘要位级全等；后续改动模拟内核时，只需把远程 `ra-qa --parity-hash` 输出的 BLAKE3 摘要与本机及 Wasm 端逐位比对即可证明跨端联机零漂移。
3. **调度边界与清理卫生**：`magpie` WeCanRemote MCP 仅由主会话或 Coordinator 调用；超过 45 秒的重型构建统一使用后台任务（`background: true`），通过 `wait` / `logs` 获取输出并在结束后显式 `close` 任务句柄，及时清理一次性临时缓存。

## 手动 CI

仓库工作流 [.github/workflows/ci.yml](../.github/workflows/ci.yml) **仅配置 `workflow_dispatch` 手动触发器**，任何推送、PR 创建或定时计划都不会自动消耗运行器配额。L2.5 与 L3 始终仅在本机完成。

| 输入项 | 默认值 | 作用 | 预估耗时（冷缓存 / 热缓存） |
| --- | --- | --- | --- |
| 必跑基线 | 始终开启 | `.gitignore` 安全探针、禁止入库扩展名扫描、工作流仅手动触发检查、Markdown 相对链接校验、`tools/` 语法编译与 `cargo test --workspace --locked` | 约 `45–80 秒`（热缓存 / 冷缓存） |
| `lint` | `true` | 运行 `cargo fmt --check` 与原生、`wasm32` clippy `-D warnings` | 增加 `10–30 秒` |
| `desktop` | `true` | 在独立 Ubuntu 作业安装 `libasound2-dev` 并检查测试启用 `gui` feature 的桌面端 crate | 约 `90 秒 / 45 秒` |
| `build_wasm` | `false` | 运行 `tools/build_engine.py --release --qa --desktop-check` 编译 Wasm（生产与 QA）并校验产物契约 | 约 `100 秒 / 50 秒` |
| `os_matrix` | `false` | 将快速检查扩展至 `ubuntu-24.04`、`macos-15`、`windows-2025` 三平台并行执行，仅在涉及平台差异或工具链升级时开启 | macOS 约 `110 秒`、Windows 约 `170 秒`（并行） |

常用手动触发命令：

```bash
# 默认：治理检查 + lint、快速测试与桌面端检查
gh workflow run ci.yml --ref main

# 改动 Wasm ABI、渲染或跨端构建脚本时追加 Wasm 作业
gh workflow run ci.yml --ref main -f build_wasm=true

# 改动路径、网络或工具链配置时追加三平台矩阵
gh workflow run ci.yml --ref main -f os_matrix=true

# 仅跑最小检查，跳过 lint 与桌面端
gh workflow run ci.yml --ref main -f lint=false -f desktop=false
```

使用 `gh run watch` 跟踪执行进度，使用 `gh run view <run-id> --log-failed` 查看失败日志。所有第三方 GitHub Action 均按完整 40 位 Commit SHA 固定，PR 正文中必须如实记录所选测试级别、实际耗时、通过项与未覆盖范围。
