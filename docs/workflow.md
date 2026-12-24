# 开发工作流：从工作分支到合并清理

[返回协作约定](../AGENTS.md) · [分级测试计划](testing.md) · [本地资源规范](resources.md) · [PR 正文模板](../.github/pull_request_template.md)

每个独立方案使用专属工作分支与 `.worktree/` 子目录，方案内每完成一个小里程碑就在该分支上独立提交。若任务跨越多个仓库或子项目，对每个项目分别独立执行本页全部步骤，并在各自的 PR/MR 中互相关联说明。

## 1. 同步主工作区、核验忽略规则并查重

在项目根目录执行以下 Bash 片段。将示例中的 `mix-parser` 替换为本次方案的简短英文名称（小写单词加连字符）。若 `$USER` 未设置或包含非英文字符，先在当前终端手动导出合法英文用户名。

> [!CAUTION]
> 根目录的 `resources/` 存放用户自备或由 `ego-browser` 下载的多版本大型游戏文件，已被 `.gitignore` 忽略。任何时候都**禁止**在根目录执行 `git clean -fdx` 或删除 `resources/`。

```bash
ROOT=$(git rev-parse --show-toplevel)
BRANCH="$USER/mix-parser"
TREE="$ROOT/.worktree/$BRANCH"
(
  set -euo pipefail
  cd "$ROOT"
  test -z "$(git status --porcelain)"
  git switch main
  git fetch --prune origin
  git merge --ff-only origin/main
  test "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)"
  git check-ignore -q .worktree/probe
  git check-ignore -q resources/probe.mix
  git check-ref-format --branch "$BRANCH"
  git worktree list
  test ! -e "$TREE"
  test -z "$(git branch --list "$BRANCH")"
  remote=$(git ls-remote --heads origin "refs/heads/$BRANCH")
  test -z "$remote"
  git worktree add -b "$BRANCH" "$TREE" main
)
```

仅在整段命令零错误返回后，再进入 `cd "$TREE"` 开始开发。若本地分支、远端分支或 worktree 路径任意一项重名，必须更换英文方案名并重新查重，不得覆盖已有分支或复用其他方案目录。若主工作区存在未提交改动或历史分叉，先核对并保留已有工作，避免强制重置。

## 2. 逐个小里程碑独立提交

每完成一个相对独立的小里程碑（例如：补齐治理文档、完成某种资产格式解码、新增一项基准测试），立即在当前 worktree 内单独提交一次 Commit。

暂存与提交前必须执行以下检查：

1. 显式暂存本次修改文件，禁止盲目使用 `git add -f` 绕过 `.gitignore`。
2. 核对 `git status --short`、`git diff --cached --stat` 与 `git diff --cached --check`，确认无空白错误、无意外带入的版权游戏文件（`.mix`、`.shp`、`.vxl`、`.tmp`、`.bag`、`.bik`、`.csf`、`.exe`、`.dll` 等）、无 `dist/`/`target/` 构建产物与本机密钥配置。
3. 遵循 [Conventional Commits](https://www.conventionalcommits.org/zh-hans/v1.0.0/) 规范撰写**多行中文提交信息**：第一行为 `类型(可选范围): 中文摘要`，空一行后在正文详细描述本次改动内容以及改动理由。测试命令输出、临时任务编号、签名和无关流水不写入提交信息。

示例：

```text
feat(formats): 实现加密 MIX 文件头与目录索引解析

新增纯 Rust 实现的 Westwood RSA 密钥块解包与 Blowfish ECB 头解密逻辑，
支持红警 2 原版与尤里的复仇中的加密及未加密 MIX 归档读取。
采用零拷贝索引表并在解析阶段统一计算文件名哈希，避免运行时重复扫描，
同时保证代码可无修改编译至 wasm32-unknown-unknown 目标。
```

若存在纯机械格式化提交（如批量 `cargo fmt`），必须单独提交并将完整 40 位提交哈希登记到 [.git-blame-ignore-revs](../.git-blame-ignore-revs)。在本地仓库执行一次以下命令即可让 `git blame` 自动跳过这些提交：

```bash
git config blame.ignoreRevsFile .git-blame-ignore-revs
```

## 3. 分级测试、推送与直接合并

1. 在 worktree 中通过 `git diff --stat origin/main...HEAD` 确认受影响路径，参照[分级测试计划](testing.md)运行所需的最低完整测试集合（L0–L3）。需要启动浏览器验证页面、交互或抓包时，统一使用 `ego-browser`。
2. 确认工作区干净后推送分支，并记录验证过的末端提交哈希 `TIP`：

```bash
git status --short
git push -u origin "$BRANCH"
TIP=$(git rev-parse HEAD)
```

若推送时发现同名远端分支已被他人新建，立即停止并重新查重，严禁强推覆盖。

3. 针对 `main` 创建 PR（GitHub）或 MR（GitLab），按[模板](../.github/pull_request_template.md)用中文完整填写五个章节：**实现方案**、**测试方案**、**测试过程**、**测试结果**、**测试结论**。不要粘贴本机绝对路径隐私或版权游戏数据。

```bash
gh pr create \
  --base main \
  --head "$BRANCH" \
  --title "docs(repo): 初始化项目治理规范与分级测试体系" \
  --body-file /path/to/pr_body.md
```

4. 确认远端分支末端仍等于验证通过的 `TIP`，在审核与验证条件满足后直接执行合并（使用 `--merge` 保留每个小里程碑的提交历史，禁止静默丢弃里程碑记录）：

```bash
gh pr merge "$PR" --merge --match-head-commit "$TIP" \
  --subject "chore(repo): 合并 $BRANCH 至 main" \
  --body "已完成全部里程碑提交与对应级别测试验证，保留原始里程碑历史合并入主分支。"
```

若出现合并冲突，在当前 worktree 解决冲突并重新跑完受影响级别的测试、更新 PR 正文后再合并。

## 4. 核实合并并彻底清理

平台显示合并完成后，切回项目根目录，按顺序验证祖先关系、清理本次已合并的远端/本地分支与 worktree，并同步根目录 `main`。只有 `git merge-base --is-ancestor "$TIP" origin/main` 返回 0，才说明工作分支末端提交已真实进入 `main` 历史；若未通过，保留现场排查，不得强删。

清理 worktree 前先执行 `git -C "$TREE" status --short --ignored`，确认 worktree 内没有需要迁出的临时文件。

```bash
cd "$ROOT"
(
  set -euo pipefail
  test "$(git branch --show-current)" = main
  git fetch --prune origin
  git merge-base --is-ancestor "$TIP" origin/main
  test "$(git rev-parse "$BRANCH")" = "$TIP"
  test -z "$(git -C "$TREE" status --porcelain)"
  git merge --ff-only origin/main
  git merge-base --is-ancestor "$TIP" main

  remote=$(git ls-remote --heads origin "refs/heads/$BRANCH")
  if test -n "$remote"; then
    test "$(echo "$remote" | cut -f1)" = "$TIP"
    git push --force-with-lease="refs/heads/$BRANCH:$TIP" origin ":refs/heads/$BRANCH"
  fi

  git worktree remove "$TREE"
  rmdir "$ROOT/.worktree/$USER" 2>/dev/null || true
  git branch -d "$BRANCH"
  git fetch --prune origin
  git merge --ff-only origin/main

  test "$(git rev-parse main)" = "$(git rev-parse origin/main)"
  test -z "$(git branch --list "$BRANCH")"
  test ! -e "$TREE"
  git worktree list
  git branch -a
  git status --short --branch
)
```

使用 `--force-with-lease` 删除远端分支可避免误删他人新推送的提交。多个已合并方案逐一核验、逐一清理，切勿误删其他仍在进行的并行 worktree。完成后应满足：

- `git worktree list` 仅剩根目录（及其他未合并的独立并行任务）。
- `git branch -a` 中本次工作分支在本地与 `origin` 均无残留。
- 根目录处于 `main` 且与 `origin/main` 完全一致，`git status --porcelain` 输出为空。
- 根目录被忽略的自备 `resources/` 目录保持完好无损。
