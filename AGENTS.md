# AGENTS.md

本文件只写规则，不写项目介绍、架构说明或编码风格。在本仓库工作的代理必须遵守以下规则。

## 一、默认工作流：每次改动 = 一个本地小版本

- 触发条件：用户提出任何代码、配置或文档改动，且没有明确说「不要提交」「先别改版本号」「只是草稿」。默认就要完整走完下面的小版本流程。
- 开工前先 `git status`：工作区里如果存在**本次改动之外**的未提交内容（别人的在途工作），先问用户怎么处理（提交 / 暂存 / 暂不动），不得擅自夹带提交，也不得擅自 stash 或覆盖。
- 流程按顺序执行，任何一步失败就停下并如实报告，不得把失败当成完成：

1. **递增版本号**：当前版本 patch +1（如 2.8.0 → 2.8.1），以下五处必须完全一致（package-lock.json 根版本也参与 release.yml 校验）：
   - `package.json`
   - `package-lock.json`（顶层与 `packages[""]` 的 version）
   - `src-tauri/tauri.conf.json`（版本准绳，构建脚本与安装器都读它）
   - `src-tauri/Cargo.toml`
   - `padlend-core/Cargo.toml`
   改完后 `src-tauri/Cargo.lock` 与 `padlend-core/Cargo.lock` 会随 cargo 自动更新，一并提交。
2. **写 CHANGELOG**：在 `docs/CHANGELOG.md` 顶部按现有格式新增 `## [X.Y.Z] — YYYY-MM-DD` 小节，说明本次改了什么；GitHub Release 的正文直接取自这里。没有小节就发不了版。每条改动只写一句话，说清改了什么、修了什么或新增了什么功能，不展开实现细节（原因、文件位置、测试数据放 `docs/PITFALLS.md` 或提交信息里）。
3. **跑测试**：前端 `npx vitest run`；引擎 `cargo test --manifest-path padlend-core\Cargo.toml`；改了外壳再加 `cargo test --manifest-path src-tauri\Cargo.toml`。测试失败不提交。
4. **本地提交**：只 `git add` 本次涉及的文件（五处版本文件、两个 Cargo.lock、CHANGELOG、实际改动的文件），提交信息沿用历史风格（英文祈使句，一句话说清改了什么）。
5. **本地构建安装包**：用 PowerShell 7 执行 `pwsh -File tools\release.ps1`。构建前确认没有 PadLend / padlend-core 进程占用文件。产物在 `dist\`：
   - `PadLend-X.Y.Z-setup.exe`（NSIS 安装包）
   - `PadLend-X.Y.Z-win64.zip`（免安装）
   - `SHA256SUMS.txt`
   构建失败 = 小版本未完成，修好后重跑；不允许只提交不构建。
- 完成标准：本地 commit 已存在 + `dist\` 下三个产物齐全 + 四处版本号一致。

## 二、未明确指示时，禁止推送与发布

- 用户没有明确说「提交并发布」时，禁止一切改变远端的操作：`git push`（含 tag）、打 tag、创建或删除 GitHub Release、修改远端分支。
- 「明确指示」指「提交并发布」「推上去发 Release」等直白表述；含糊的追问、闲聊或「弄好了吗」都不算。
- 小版本只停留在本机：`git commit` 即可。

## 三、发布（仅当用户明确指示）

1. 先确认：工作区干净、四处版本号一致、`docs/CHANGELOG.md` 有对应版本小节、本地小版本构建成功。
2. 汇总未发布版本：如果自上一个已发布 tag 以来积攒了多个未发布的小版本，把它们的改动一并写进本次版本小节（按版本分组或合并成一份清单）并提交。`release.yml` 只取 tag 对应版本的小节，不合并就会漏掉之前几个小版本的内容；这一步属于发布准备，不另占版本号。
3. `git push origin master`
4. 打 tag `vX.Y.Z`，与四处版本号完全一致
5. `git push origin vX.Y.Z`，触发 `.github/workflows/release.yml` 自动构建并发布 Release（正文取自 CHANGELOG 中本版本小节，第 2 步必须在此之前完成）
- tag 与版本号不一致时该工作流会直接失败，不要绕过。
- Release 正文与 CHANGELOG 条目保持一句话说明：改了什么、修了什么、新增了什么功能，不展开实现细节。

## 四、始终不做

- 不 force push、不改写已推送的历史、不删除已有 tag。
- 不把 `dist\`、`frontend-dist\`、`src-tauri/target\`、`node_modules\` 等产物加入版本库，不用 `git add -f` 绕过 `.gitignore`。
- 不代替用户决定发版，不自动发布。
