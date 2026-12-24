# Red Alert Web 协作约定

- 默认分支为 `main`。项目根目录始终保持在最新 `origin/main`，所有开发均在 `.worktree/` 下的独立工作区进行。
- 本仓库采用 **100% 纯 Rust** 双端架构（Windows / macOS / Linux 64 位原生客户端 + `wasm32-unknown-unknown` 网页端），禁止引入 C/C++、Emscripten 或 SDL2 依赖；核心层严格保持单向依赖与跨平台位级确定性，详见[架构设计](docs/architecture.md)。
- 坚持**垂直切片持续可玩**原则：每个重构里程碑均同步保持 Web 端（同标签页 `?edition=ra2|roc|yr|mo` 四版本增量无感热切换）与 64 位原生三端可编译、可运行。
- 严禁将版权游戏资源（`resources/`、`.mix`、`.shp`、`.vxl`、`.tmp`、`.bag`、`.bik`、`.csf`、`.exe`、`.dll` 等）、本机配置、依赖目录与构建输出（`dist/`、`target/`）纳入版本控制；绝不对 `resources/` 执行 `git clean` 或破坏性操作。
- 涉及多个项目或仓库时，每个项目必须独立执行本约定中的分支、提交、测试、PR/MR 合并与清理全流程。
- 需要控制浏览器进行联调、抓取或端到端验证时，统一使用 `ego-browser`。

## 分支与 Worktree 工作流

- 从最新 `origin/main` 起步，所有工作分支名使用纯英语，格式为 `$USER/<英文方案简述>`（推荐小写单词加连字符，如 `huiliu/mix-parser`、`huiliu/lua-hot-reload`）。
- 创建前必须确认 `.worktree/` 已被 `.gitignore` 忽略，并对本地分支、远端分支与现有 worktree 完成查重，禁止复写已有分支或复用他人工作目录；完整命令见[工作流指南](docs/workflow.md)。

## 提交规范与里程碑粒度

- **每个小里程碑（milestone）都必须在所属工作分支上单独提交 Commit**，禁止将多个无关里程碑混为单次提交。
- 严格遵循 [Conventional Commits](https://www.conventionalcommits.org/zh-hans/v1.0.0/) 规范使用中文编写提交信息，格式为 `类型(可选范围): 中文摘要`。可用类型：`feat`、`fix`、`docs`、`refactor`、`perf`、`test`、`chore`、`build`、`ci`、`style`；范围限定为单个 `[a-z0-9-]+` 模块或领域名（如 `formats`、`sim`、`render`、`lua`、`wasm`、`docs`、`repo`）。
- **提交信息强制多行且尽量详细**（标题与正文之间空一行），**正文只描述本次改动的内容以及改动理由**；不写测试流水、任务编号、签名或无关过程说明。纯格式化提交单独提交并登记至 [.git-blame-ignore-revs](.git-blame-ignore-revs)。

## 拉取请求与合并交付

- 验证通过后推送工作分支并针对 `main` 创建 GitHub PR 或 GitLab MR，完整填写[五段中文模板](.github/pull_request_template.md)：**实现方案**、**测试方案**、**测试过程**、**测试结果**、**测试结论**。
- 验证通过且满足合并条件后直接合并（保留里程碑提交历史）。
- 合并完成后必须通过祖先校验核实工作分支末端提交已真实进入 `main` 历史，随后将本次已完成合并的远端分支、本地分支与 `.worktree/` 目录全部清理干净，确保零残留，并将项目根目录同步到最新 `origin/main`；核验与清理命令见[工作流指南](docs/workflow.md#4-核实合并并彻底清理)。

## 纯 Rust 工程与代码风格

- 边界处一次性校验外部输入（二进制资产、INI、远程 CAS 包、Lua 脚本），内部模块传递强类型结构，不做重复防御性校验，也不为未经证实的边缘假设提前过度抽象。
- 逻辑函数保持单一职责与早返回（early return），避免深层 `else` 嵌套与无意义的临时变量；仅在确实命名了清晰业务概念或被多处复用时提取辅助函数。
- 模拟内核禁止跨平台不确定的浮点路径与无序容器迭代（如直接遍历 `HashMap` 影响模拟顺序），统一采用整数 Lepton、定点数及确定性有序结构。
- 不使用 `git add -f` 绕过忽略规则；提交前逐项核对 `git status --short`、`git diff --cached --stat` 与 `git diff --cached --check`。

## 分级测试与手动检查

- 设计测试架构与新增用例时，**必须综合评估时间、计算、下载与人工代价成本**，优先选择能覆盖改动风险的最低测试级别，制定并维护[分级测试计划](docs/testing.md)（L0–L3）。
- 仓库 [CI 工作流](.github/workflows/ci.yml) 仅允许 `workflow_dispatch` 手动触发，禁止配置 `push`、`pull_request` 或定时触发。
- 迭代编写期间避免反复运行耗时的全量检查；在准备提交或创建 PR 前按受影响路径统一执行对应级别的验证并如实记录耗时与未覆盖项。本地四版本资源准备方式见[本地资源规范](docs/resources.md)。
- 重型 Windows 64 位原生编译、DX12/Vulkan 双后端 GPU 回归、四版本多 GB 资产 CAS 打包、多核战役压测与原版 Win32 二进制黄金轨迹采集，优先通过 `magpie` WeCanRemote 卸载至远程游戏电脑执行，具体分工与配方见[分级测试计划](docs/testing.md#远程-wecanremote-卸载验证)。

## 维护原则

- 本文件遵循**精炼、分段明确**的写作标准，始终贯彻落实**渐进式披露原则**。
- 此处仅保留必须遵守的核心硬性规则与文档入口；具体命令行脚本、分级测试矩阵、资源目录布局、系统架构细节与故障排查手册统一在 [./docs](docs/) 下的 Markdown 文档中维护，避免主约定膨胀。
