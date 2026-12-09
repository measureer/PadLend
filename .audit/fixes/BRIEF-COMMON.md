# PadLend 2.8.0 修复批次 — 公共约定（所有修复 agent 必读）

仓库：C:\Code\PadLend（Windows，master 分支，git 工作区当前仅 .audit/ 未跟踪）
目标：按 .audit/AUDIT-2026-12-08.md 核对并修复问题，最终由 lead 出 2.8.0 安装包给用户真机测试。

## 硬性规则
1. **先核对再修**：每条审计结论都要回读源码确认。审计可能有误——若结论不成立，不要改代码，在报告里写明「不成立 + 证据（文件:行号 + 代码摘录）」。
2. **最小改动**：只改与该问题相关的行，不重构无关代码、不重排格式、不批量改注释、不升级依赖。
3. **不许 git 写操作**：禁止 git commit / checkout / stash / reset / push。git status / diff / log 只读可以。
4. **不要跑 release 构建**：禁止 cargo build --release、npm run tauri build、tools/release.ps1（lead 统一出包）。允许 cargo check / cargo test / npx vitest run / npm run build。
5. **cargo 目标目录共享**：同一时间别的 agent 也可能在编译。看到 "Blocking waiting for file lock on build directory" 属于正常，等它（不要删 target/、不要 kill 进程）。
6. **注释用中文**，与仓库现有风格一致（简洁、说明「为什么」而不是「做了什么」）。改动处若原注释过时，一并更新。
7. 保持不变量：任何「先发布事件/写状态再失败」的路径都要保证失败时状态可回滚或不写入。
8. 修完必须自证：能加/改单测的加单测（同文件 #[cfg(test)] 模块风格）；不能加测试的说明原因，并至少跑一次 cargo check 通过。
9. 报告写到 .audit/fixes/<你的名字>.md，格式见下。最后一条消息把报告要点（每条：结论/改动/验证）压到 40 行以内返回。

## 报告格式
```
# <area> 修复报告
## A8 <标题>
- 核对结论：确认存在 / 不成立（附证据）
- 根因：...
- 改动：文件:行号 简述
- 验证：cargo test xxx / 新增测试名 / 未覆盖原因
```

## 基线（修前）
cargo test padlend-core: 628 passed / 10 ignored（另有 integration 6 例）
src-tauri 单测较少；vitest 95 passed；npm run build 通过。
