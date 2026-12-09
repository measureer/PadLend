# 2.8.0 修复计划（lead 维护，最后更新 01:29）

## 已完成的 agent（报告在 .audit/fixes/）
- task-1 router-p0：A8/A9/A10/A11（logic/router.rs）已完成，router-p0.md
- task-2 tablet-p0：A1/A2/A6/A7/A13（tablet/adb.rs、session.rs、server.rs、constants.rs）已完成，tablet-p0.md
- task-3 service-p0：A3/A4/A5/A12/A14/A15（service/engine.rs、api.rs、diagnostics.rs、main.rs、src-tauri/bridge.rs、win/mask.rs）已完成，service-p0.md；cargo test 665 passed
- task-4 fe-clean：前端 P2/P3（src/**）已完成，fe-clean.md；vitest 117 passed

## 进行中的 agent（文件互不重叠）
- task-5 fe-b6（fe-b6）：src/** 的 B6 用户可见问题 + E 组文案。lead 之后不再动 src/**，除文档型小改。
- task-6 router-p2（router-p2）：logic/router.rs + win/desktop.rs。P2#8 角落裁决单一来源、P2#11 learn_warp_ratio 合并、P3 held_buttons/last_report/SessionPort/313、P1 truth_seen/gate.requests/winmm/CONSECUTIVE_WRITE_FAILURES/rdebug 三趟遍历。
- task-7 win-p1（win-p1）：win/{hotkeys,keyboard_hook,rawinput,dpi}.rs + src-tauri/src/{commands,tray,shell_log,lib}.rs。B5 竞态（hotkeys stop 抢 registered、install 超时、thread_id 不清零、看门狗）、rawinput HANDLER、dpi 误判、P2#14 commands 退出去重、P2#9 join_with_timeout 三份、P3 tray 不 emit。（bridge.rs 不属于它）
- task-8 tablet-p2（tablet-p2）：tablet/**、constants.rs、src-tauri/src/audio.rs。HID 常量 2 份、音频常量 2 份+不重采样、P3 tablet 死代码、P2#3 无线判定改调 logic::net、P2#20 两套键盘状态机。
- task-9 service-p2（service-p2）：service/**、config.rs、logic/{geometry,metrics,ports}.rs、新建 logic/{adb_devices,paths}.rs、src-tauri/src/bridge.rs。P2#1/#2/#4/#10/#12/#13/#18/#19/#21、P3 service 死代码与 3 个死 RPC、device.server_port 范围。

## lead 自己最后收口（等 agent 全停后）
1. P2#3 剩余副本：logic/net.rs 已建，tablet/ 与 service/ 各自改完；srctauri/前端如有副本 lead 补。
2. P2#7 passthrough VK 名两份：keymap::lookup_vk_name 暴露后 router.rs:1501-1539 改调（router-p2 与 tablet-p2 都停后做）。
3. P2#10 shell_log.rs:29-34 日志目录改调 logic::paths（win-p1 停后做）。
4. P2#4 tablet/adb.rs:224 解析改调 logic::adb_devices（tablet-p2 停后做）。
5. P2#14 剩余的 actions.ts/client.ts 双发 shutdown 与 bridge.rs:167 app.shutdown：确认幂等并删一侧。
6. P3 死设置：ui.tray_notifications（README/DESIGN/CHANGELOG 承诺但 tray 无气泡）、ui.language（仅解析无 i18n）——决定：从前端设置页移除或标注「预留」，Rust 侧保留字段兼容旧配置。
7. 版本号：README.md:7 改 2.8.0 + 2.8.x 摘要句（全仓仅此一处需改）。
8. docs/CHANGELOG.md 加 [2.8.0] 小节（## [x.y.z] — 日期 + ### 修复/### 已知问题/### 验证）。
9. docs/PITFALLS.md 追加 2.8.0 条目（接 1820 行后，格式照 #53：## 序号. 版本：现象（日期）+ 表格）。
10. 全量回归：cargo test（padlend-core lib+bins+integration）、cargo clippy、npm run build、npx vitest run。
11. 出包：pwsh tools/release.ps1 -SkipTests → dist/PadLend-2.8.0-setup.exe + PadLend-2.8.0-win64.zip + SHA256SUMS.txt；再手工核对安装包能启动（或用 smoke-engine.ps1 冒烟引擎）。

## 已知残余风险（写进 CHANGELOG 已知问题 / PITFALLS）
- A10：drain 取出报文到写出之间的窄窗口，仍可能有一条鼠标报文排到松手之后（已从「整队重放」缩到单条）。
- A14：外壳先退出时 60s 看门狗随进程消失，引擎靠 stdin EOF 跑有界清理；引擎自身死锁靠下次启动 A15 孤儿清理兜底。
- 2.7.1 遗留：快速穿入瞬间指针仍可能被甩到平板底部（S5/ABS 未做）。