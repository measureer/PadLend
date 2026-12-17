# Changelog

遵循 [Semantic Versioning](https://semver.org/)。

## [2.8.8] — 2026-12-18

清理审计确认的死代码，并把 README 重写为面向 GitHub 访客的项目展示文档。

### 清理

- 删除无生产调用的配置、常量、事件、指标、遮罩、键盘映射与平板会话扩展 API 及对应测试。
- 删除仅测试使用的 ScrcpyServer 启动/停止流程与相关测试辅助代码。

### 文档

- 重写 README：聚焦功能特性、快速开始、配置、架构与开发说明，移除逐版本变更历史。

## [2.8.7] — 2026-12-18

全项目审计修复版：修复发版流程、设备注册表、路由器状态机、平板连接层、前端交互与文档中的一批缺陷和不一致。

### 修复

- 发版工作流改用 PowerShell 7 执行发布脚本并补跑外壳单测，发布脚本删除不可达分支，安装包补齐 vendor 说明文件。
- 版本校验纳入 package-lock.json 根版本，并修正 vendor/adb 文本文件换行导致校验和与清单不一致的问题。
- 修复设备注册表按字节截断中文错误信息导致 panic、合并记录丢失端点或硬件身份、端口回绕以及损坏记录无法重建。
- 修复配置保存与布局保存失败后内存配置不回滚、取消连接不还原设备地址、后台补写 MAC 篡改当前设备以及 RPC 重复关停。
- 修复诊断包 IPv4 句末标点漏脱敏与同秒导出覆盖，修复路由器入口比例未加载、接管快捷键抬起跨状态卡键、校准被入口限速干扰等缺陷。
- 修复 UHID 创建写失败仍报成功、重连音频失败不回退、看门狗心跳非原子写入、adb 管道读线程无上限等待与清理超时预算相乘。
- 修复双击修饰键被自动重复误触发、小键盘加减热键映射错位、遮罩 ClipCursor 释放遗漏与窗口类注册失败被永久缓存。
- 修复设置输入框 Esc 仍提交、快捷键录制把自动重复当双击、校准轮询泄漏、连接取消被当成失败、剪贴板同步竞态与托盘无法还原最小化窗口。
- 修复普通退出时 adb 读线程卡死、mDNS 同 IP 多端口与重名实例漏发现、ARP 管道死锁、无线地址规范化与畸形 TXT 解析问题。
- 同步更新 README、故障排查、设计文档与 issue 模板中的过时说明，并补充回归测试。

## [2.8.6] — 2026-12-13

完善异常退出与设备刷新：电脑休眠/关机后平板自动恢复外放，刷新设备会重连已知无线端点。

### 修复

- **电脑休眠或强制关机后平板仍然静音**：会话期间在平板保留心跳看门狗，电脑一停（休眠、断电、进程被强杀）平板就自动结束 scrcpy 服务并还原指针速度与熄屏设置，声音回到平板。
- **休眠前不断开连接**：注册 Windows 休眠/恢复通知，休眠前主动断开会话并让平板恢复外放，恢复后自动重连。
- **刷新设备提示在局域网内找不到平板**：刷新时先按注册表重连已知无线端点，局域网探测的超时从 1 秒放宽到 1.5 秒，adb 已在线时不再重复探测。

### 测试

- 新增平板看门狗脚本与心跳、休眠断连/恢复重连、刷新重连候选顺序、前端刷新流程的测试。

## [2.8.5] — 2026-12-09

更新发布流程规则：Release 正文汇总上一个已发布版本以来的所有未发布小版本，每条改动只用一句话说明。

### 文档

- AGENTS.md 补充上述发布说明规则。

## [2.8.4] — 2026-12-09

穿屏限速的回落再放缓：0.3s 硬窗口不变，平滑回落从 0.2s 延长到 0.5s，总限速时长变为 0.8s。

### 调整

- **回落时长 0.2s → 0.5s**：2.8.3 的 0.2s 回落虽然消除了硬截止那一下，但余量集中在前 0.1s 放完，快速甩动时仍会觉得「很快就追上手速」。现在按 0.5s 摊开，每帧只多放一点，速度慢慢爬回正常。
- 令牌桶、丢弃策略、出口 overflow / 学比例 / 校准的统计口径都不变，只是回落斜率变为原来的 0.4 倍。
- 理论最大限制时长 0.3 + 0.5 = 0.8s（此前 0.5s）。

### 测试

- `entry_speed_limit_releases_smoothly_after_the_hard_window` 改为每 1/4 回落时长采样：硬窗口 48 → 1/4 处约 60 → 中点约 85 → 3/4 处约 110 → 结束后 120，验证放行量单调、结束处无台阶。

### 文档

- PITFALLS #61 更新为最终参数（回落 0.5s、总时长 0.8s）；`ENTRY_SPEED_*` 注释同步。

## [2.8.3] — 2026-12-09

穿屏限速的手感修正版：硬限速从 0.5s 缩到 0.3s，再用 0.2s 把放行比例平滑抬回 1，窗口结束时指针不会再「一下子变快」。

### 修复：限速窗口结束时的速度台阶

- **硬窗口 0.5s → 0.3s**：实测放大倍率在最后一条 warp 报文后约 100ms 内回落，0.3s 已把「穿屏这一拨」盖住；少压 0.2s 也少吃掉用户正常使用时的位移。
- **窗口末尾加 0.2s smoothstep 平滑回落**：2.8.1 是硬截止，用户正以 2000+ px/s 甩动时，指针会在相邻两帧之间从 1600 px/s 跳到实际手速。现在令牌桶照旧（稳态 1600 px/s、起手 48px、超出按比例削掉且不补发），但被削掉的部分按 `ratio = r + (1 - r) * s` 逐帧放行（s 为 smoothstep 进度），两端导数为 0；总时长仍是 0.5s。
- 出口 overflow、出口学比例、校准计数继续按限速后的位移统计，口径不变。

### 测试

- 新增 `entry_speed_limit_releases_smoothly_after_the_hard_window`：同一 120 计数在硬窗口内放 48、回落中点约 86、尾段逼近 120，验证放行量单调抬升、结束处没有台阶。
- 原 `entry_speed_limit_expires_after_the_window` 改为 `entry_speed_limit_expires_after_the_soft_window`（总窗口过后 1:1 放行）。

### 文档

- 新增 PITFALLS #61；`ENTRY_SPEED_*` 常量注释同步更新。

## [2.8.2] — 2026-12-09

键盘转发补漏版：接管后逗号、句号一直打不出来（映射表漏了这两个 VK），小键盘与 PrintScreen 这类系统键同样发不出去；顺带修掉「映射不出来的键在本机和平板两边同时失灵」。

### 修复：标点与特殊按键转发不出去

- **补上 `VK_OEM_COMMA` / `VK_OEM_PERIOD`**：附录 B 的静态表只收了部分 `VK_OEM_*`，逗号与句号一直漏着。接管期间 `keyboard.suppress_pc` 会把本机那份也吞掉，而平板那边又没有对应 usage，于是中文输入最常见的「，。」两边都不出来，用户看到的就是「这个键坏了」。
- **补齐小键盘与系统键**：`VK_NUMPAD0..9`、乘/加/减/除/小数点、`VK_NUMLOCK`、`VK_SCROLL`、`VK_SNAPSHOT`（PrintScreen）、`VK_PAUSE`、`VK_OEM_102`（非美式布局的反斜杠/竖线键）。只收 HID usage `0x04..=0x65`——UHID 键盘描述符的 Logical Maximum 就是 0x65（与 scrcpy 一致），更高的 usage 平板不认。
- **`VK_CLEAR` 与 `VK_NUMPAD5` 同 usage**：NumLock 关闭时 Windows 报的是 `VK_CLEAR`（0x0C），两者必须都落到 0x5D，否则小键盘 5 会随 NumLock 状态时好时坏。主表保持 usage 单向唯一，别名单独放一份。
- **映射不出来的键不再被静默吞掉**：音量键、F13+、浏览器键等超出描述符上限的键，以前按下后本机被 `suppress_pc` 吞掉、平板也收不到，用户只看到「按了没反应」。现在判定为不可转发后原样放行给 PC（新增 `KeymapPort::supports` 与 `keymap::is_forwardable` 做分叉），并记一条 debug 日志。

### 测试

- `keymap`：补齐表逐条对拍（独立抄本）、标点与小键盘的按下—抬起回路、`VK_CLEAR` 别名、`is_forwardable` 边界。
- `router`：映射不出来的键必须放行且不进键位表；内置键位表对标点/系统键与超限键的判定。

## [2.8.1] — 2026-12-09

手感与界面收尾版：给穿屏进入后的头半秒加上限速，默认主题换成亮色，设备列表可以选中复制、也不会再把「最后在线」截掉，并删掉设备页里过时的静态连接步骤。

### 修复：穿屏瞬间指针被放大

- **穿屏后 0.5 秒内的用户位移加上限**：入口 warp 会把平板的速度估计顶到饱和，用户紧接着再推一下就被放大 1.5–2 倍，直接冲到屏幕边。新增令牌桶（稳态 1600 px/s、起手 48 px、窗口内总量 800 px），超出部分按比例缩小并丢弃、不排队补发；出口 overflow 改按限速后的位移统计。根因与取舍见 PITFALLS #60。

### 界面

- **默认主题改为亮色**：新装或配置缺项时用亮色；`ui.theme` 非法值也回退亮色。已有配置里写明 `theme: dark` 的保持暗色，右上角按钮仍可切换。
- **设备列表文字可选中复制**：行容器由 `<button>` 改为带 `role="button"` 的 div，保留 Enter/Space 选中，鼠标可拖选序列号、地址与最后在线时间后直接复制。
- **「最后在线」不再被省略号吃掉**：元信息拆成可收缩的主段与不收缩的时间段，窄窗口下只截前半段。
- **设备详情去掉静态「连接步骤」**：连接后会自动读取真实分辨率与输入参数，这段说明已与实际流程不符。

### 文档

- 新增 PITFALLS #60；README 与 DESIGN 的示例配置改为 `theme: light`。

## [2.8.0] — 2026-12-09

只读审计（`.audit/AUDIT-2026-12-08.md`）后的修复版：15 条 P0 逐条回读核实并修复（其中个别审计描述与当时实现不符，按真实缺陷处理，例如退出链的真正问题是清理顺序而不是残留 marker），另清理 P2 一致性问题与 P3 死代码。根因与修法细节见各条提交正文与 PITFALLS #54–#59。

### 修复：会永久卡死的故障

- **首次连接/重连不再永久卡住**：adb 读取线程改成有上限的 join（kill 只杀掉 adb 客户端，adb server 是持有管道的孙进程，管道不 EOF 时旧实现永远等不到超时）。
- **连接期一次 panic 不再让自动重连永久失效**：连接标志用 RAII 守卫复位，panic 后也能再次连接（此前 `connect_in_progress` 永真，状态永久 FAULT）。
- **退出链不再被外壳 8 秒强杀打断**：外壳只发一次关停、无条件关 stdin（EOF 兜底）、主线程最多等 1.5 秒、后台 60 秒再 `taskkill`；引擎侧先把遮罩释放与光标解锁做完，再去做有超时的 adb 清理；启动时残留的 `exit.clean` 先删掉，被强杀也不会跳过下次的孤儿清理。
- **键盘钩子安装超时不再「状态已 FAULT、钩子还在吞键」**：超时分支真正停线程并回收，线程装钩子前检查停止标志；热键线程停止后不再抢走新一轮的 `registered`/`thread_id`。

### 修复：会留下脏状态的故障

- **PC 不再卡键**：键盘报文下发失败时回滚「按下已按 suppress 记账」，抬手不会被吞掉。
- **交还/急停后不再有迟到报文**：清空发送队列（与入队同锁），全松之后不会再冒出一条按键或点击；出口门控两个分支统一为「不补发」，删掉从未送达的 replay。
- **热键按住不再连发**：注册加 `MOD_NOREPEAT`。
- **一个控制 socket 只有一个写者**：`send_quiet` 与发送线程共用写锁，flusher 换代校验 + 停止时 join 2.5 秒（大于 2 秒写超时），旧 flusher 不会和新会话并存。
- **adb server 归属不再误判**：归属按命令执行结果更新（不再一次探测永久固化）、端口读 `ANDROID_ADB_SERVER_PORT`、`kill-server` 前复核确实在监听且 rc==0 才复位 —— 退出时不会再掐断别的工具的 adb server。
- **adb 子进程有 Drop**：kill 后 500ms 内回收；stderr 末尾 4KB 进握手超时文案，`app_process` 启动失败不再只能等 30 秒。
- **幽灵 UHID 清理真的会执行**：校验命令由 HID 设备名常量生成（旧串 `grep scrcpy` 恒为 0，清理与告警全部不可达）。
- **设备页不再被重定位结果覆盖**：`locate_devices`/自动重定位只回填 `located`，不再用空列表整体替换设备表。
- **诊断包真的脱敏**：summary/errors 与正文同一套规则，补上短序列号、IPv6（含 `::` 压缩）、连字符 MAC、大小写与正斜杠用户目录；`device.serial` 返回真实序列号（与类型声明一致）。
- **`PADLEND_SIMULATE=0` 不再反而进演示模式**：两侧统一只认 `1/true/yes/on`，外壳也不再重复注入。
- **孤儿遮罩不再误杀**：`TerminateProcess` 前校验进程镜像路径与创建时间，身份读不到就保守跳过。
- **Raw Input / DPI 的静态状态**：删除全局 HANDLER，handler 与统计收进窗口 `GWLP_USERDATA`（不再伪造 `&'static`）；注册失败也会销毁窗口并回报启动失败；DPI 感知缓存真实级别，System-Aware 回退不再记成功。

### 修复：用户可见的交互问题

- 设置页编辑时不再丢掉引擎侧新配置，新增「放弃修改」；保存只提交改动过的字段（已删除的序列号不会复活）。
- 连接与断开各有忙碌标记；收到 `service:disconnected` 清空状态、设备事实与指标。
- 布局页不再吞掉权威 placement；画布单击/双击不再误标脏；「从列表移除」改成两段确认（4 秒自动撤回）。
- 剪贴板回写环断掉（平板复制不再被当成 PC 复制写回去）；检查更新失败不再退化成 `fetch`（会撞 CSP）；日志增量去重；向导保存失败不再关窗；进入设备页不再叠加扫描。

### 清理与一致性（P2/P3）

- 单一来源：无线端点判定（`logic::net`）、`adb devices` 解析（`logic::adb_devices`）、日志目录（`logic::paths`）、配置默认值（新增与 fixture 的全字段对拍）、配置校验（`validate` 走 `validate_tree`，删第二套规则）、角落裁决（FakeDesktop 复用生产打分，新增 200 组同输入同输出对照）、朝向桶、`join_with_timeout`、passthrough 键名（删 router 私有的第二份兜底表）、RPC 白名单与 dispatch（由表推导，删手抄名单）。
- 删除三个死 RPC（`config.get` / `engine.state` / `engine.metrics`）及前端表项；`device_entry` 的 id 由注册表直接给出，不再先拿 serial 占位。
- 死代码/死设置：`uhid::KeyboardState`、`protocol` 的触摸/滚轮消息常量、`session` 一批零调用方法、router 的 `held_buttons`/`last_report`、mask 死常量、托盘两个不可达事件分支、`server_jar`、metrics 第二个入口；`ui.tray_notifications` 从未实现，开关从设置页移除（配置字段保留以兼容旧配置）。

### 已知问题

- 快速穿入的一瞬间，指针仍可能被甩到平板底部停住（2.7.1 遗留，慢速进入无此现象）。
- 交还/急停会清空队列，但「取出报文 → 写出」之间的窄窗口仍可能有一条鼠标报文排在松手之后（已从整队重放缩小到单条）。
- 托盘气泡通知仍未实现；托盘「退出」与「打开日志目录」在壳内直接处理，不经前端。
- 本轮只做静态验证与单元/集成测试，未做真机回归。

### 验证

- `cargo test`（padlend-core）：700 例通过 / 10 ignored（693 lib + 1 bin + 6 集成）；`cargo test`（src-tauri）：12 例通过 / 2 ignored；`npx vitest run`：140 例 / 27 文件；`npm run build` 通过。
- clippy：29 warnings（与 2.7.1 同级，无 error、无新增类别）。
- **真机回归待做**：连接/断开、穿屏与回程、急停、退出后无残留进程与遮罩、托盘退出与日志目录、诊断包脱敏。

## [2.7.1] — 2026-12-08
自上个 GitHub Release（2.6.5）以来的首次上架，本节汇总期间的全部修复；2.6.6–2.7.0 只发过本地测试包，未上架。根因与修法的细节不在这里展开：2.6.6–2.7.0 见下面各版本小节，2.7.1 见对应提交正文与 PITFALLS #53。

### 修复

- **快速穿屏不再卡顿、指针不再闪到平板底部**（2.6.6）：手速快时穿屏那一下不再卡顿乱跳；指针也不再先闪到平板底部再回到入口点。
- **平板 → PC 不再提前交还**（2.6.6）：指针真正贴到边才交还，不再还没到边就先跳回 PC。
- **快速甩动不再越落越后**（2.6.6）：高速移动时不再出现手已停、指针还在追着跑。
- **入口提速尝试已回退**（2.6.7 → 2.6.8）：2.6.7 尝试加快入口搬运，真机实测反而更差，2.6.8 整体回退，行为与 2.6.6 一致。
- **穿入不再沿边扫动**（2.7.0）：从显示器穿入平板，指针就地出现在穿入位置，不再先沿边扫到映射点。
- **快速穿入不再回拽**（2.7.1）：快速穿入平板后一停手，指针不再自己从底部拽回上边。
- **设备列表不再混入外来「设备」**（2.7.1）：本机其它 adb server 上的离线残留不再列进设备页，卸载勾「删除所有数据」后也不会再出现。
- **adb 只连自己的 server**（2.7.1）：PadLend 改用自己的 adb server，不再与本机其它软件自带的 adb 相互干扰。

### 已知问题

- 快速穿入的一瞬间，指针仍可能被甩到平板底部停住（慢速进入无此现象），留待后续版本处理。

### 验证

- `cargo test`（padlend-core）：628 passed / 10 ignored；npm test 全绿；真机回归：快速穿入手一停不再回拽，设备列表已清干净。

## [2.7.0] — 2026-12-08（未发布）

### 修复

- **从显示器右下角穿进平板时，指针先沿上边沿从左扫到右，进入瞬间加速度被放大数倍（漂移）**：入口点由 PC 光标在显示器边上的位置绝对映射得到（右下角 ⇒ (3199,0)），而平板指针停在上次出口的 (0,0)，UHID 只能发相对报文 —— 3199px 的沿边差被拆成 74 条 7 计数报文，约 0.15s 内连发，Android 的速度估计把它当成满速甩动（约 2 倍放大，并延续到进入后的 40–100ms 位移）。修法（S1）：有指针真值且真值与入口边法线距离 ≤ `ENTRY_ALONG_SNAP_NORMAL_PX`(64) 时，入口目标的沿边轴改用真值，只走法线轴 warp + pin；其余情况保持原绝对映射。代价是有意放弃「入口点与推入位置成比例」（DESIGN AC3.2）—— 入口不再可见地扫动，比例只在一次穿屏内可感知。

### 新增

- 常数 `ENTRY_ALONG_SNAP_NORMAL_PX`(64.0)。
- Router 调试日志新增 `cap.entry snap along truth=... gap=... landing=...`。

### 验证

- `cargo test`（padlend-core）：625 passed / 10 ignored。新增 `entry_snaps_along_to_pointer_truth_when_pointer_is_on_the_edge`；`entry_uses_pointer_truth_instead_of_home_pin` 断言不变。
- **真机回归待做**：从显示器右下角穿入确认指针直接出现在入口边、进入后不再漂；从平板左上角穿回仍回到原位置。

## [2.6.8] — 2026-12-07

### 回退

- **2.6.7 的入口改动整体回退**（16 位相对轴、入口 warp 压到 ≤3 条、入口后 40ms 位移冷却）：真机装上 2.6.7 后体验**比 2.6.6 更差**，用户要求回退。代码按 `git revert` 回到 2.6.6 的引擎行为（`MOUSE_REPORT_SIZE` 回到 4、`warp_to_calibrated` 回到 7 计数拆包、去掉 `SendMsg.not_before` / `ENTRY_SETTLE_S` / 入口冷却），只保留与手感无关的测试稳健性修复（`ports.rs` 的桌面刷新断言不再依赖显示器数量）。
- 2.6.7 未曾发布到 GitHub Release，只有本机测试包；`docs/PLAN-2.6.7-mouse-speed.md` 随回退删除，结论记入 PITFALLS 50，下一轮换思路再试。

### 验证

- `cargo test`（padlend-core）：624 passed、10 ignored（与 2.6.6 一致）；`cargo test`（src-tauri）：9 passed、2 ignored；npm test：95 passed / 16 files。
- 引擎源码与 2.6.6 逐行一致（`git diff 955a736^ -- padlend-core` 只剩 `ports.rs` 那一处测试断言与版本号）。
## [2.6.7] — 2026-12-07

### 修复

- **手速一快，进入平板的那一下指针还是「飘」**：2.6.6 去掉了入口的同步 adb 和 230 条扫角，但入口 warp 本身没变 —— 2100px 要拆成约 55 条 `±7` 计数的报文，发送线程一条 2ms，等于持续 110ms 的高速串。平板的速度估计被这串加热（PointerVelocityControl 按报文间隔估速，看到的是「每 2ms 7 计数」的狂甩），紧随其后的用户位移再被放大 1.5–2 倍，落点就冲到贴边那条边的尽头。修法：HID 描述符的 X/Y 从 8 位改成 **16 位相对轴**（报告 4 → 6 字节，`HID_CLAMP` 127 只约束普通移动），入口 warp 按 20%/40%/40% 压进**最多 3 条**报文；burst 之后再压住用户位移「排空时间 + `ENTRY_SETTLE_S`(40ms)」，只延迟不丢（模型照常前进），按键/滚轮一到就先放行被压的位移，点击时序不变。
- **描述符有两份，改一份等于没改**：`create_uhid` 真正下发的是 `constants::HID_MOUSE_DESCRIPTOR`，`tablet::uhid` 里还有一份协议侧副本。只把后者改成 16 位时，平板仍按 4 字节解析 6 字节报告 —— 不报错，指针完全不动。两份已同步，并新增 `descriptor_copies_stay_in_sync` 钉住逐字节一致（含 `MOUSE_REPORT_SIZE` 与描述符位宽对得上）。

### 变更

- `MOUSE_REPORT_SIZE` 4 → 6；新增 `HID_WIDE_CLAMP`(32767)，`HID_CLAMP`(127) 只用于普通移动。
- 常数 `ENTRY_SETTLE_S`(0.04)。
- `SendMsg` 新增 `not_before`；`drain` 遇到未到期的队头就停（不越过、不乱序），`release_held_movement` 在有按键/滚轮时整体放行。

### 验证

- `cargo test`（padlend-core）：627 passed、10 ignored。新增/改写：`mouse_report_is_six_bytes`、`mouse_report_spans_both_bytes_of_the_16_bit_axis`、`mouse_report_clamps_to_hid_ranges`、`descriptor_copies_stay_in_sync`、`calibrated_entry_warp_matches_android_saturated_ratio`（warp ≤3 条且落点仍落在 21px 内）、`entry_cools_movement_but_never_delays_clicks`。
- npm test：95 passed / 16 files；`cargo check`（padlend-core、src-tauri）无警告。
- **真机回归待做**（本次未连接平板）：先确认 16 位报告被 Android 接受（最坏情况是设备建不起来、指针完全不动，回滚 2.6.6 即可）；重点看快速穿屏的落点、进入平板后是否还「飘」、点击是否跟手。
## [2.6.6] — 2026-12-06

### 修复

- **手速一快，穿屏就卡顿/乱跳、指针从贴边那条边瞬移到平板底部**：入口在 Raw Input 线程同步跑 `dumpsys input`。`facts_at` 原来只在设备事实**变化**时由 `set_facts` 更新，而 `apply_orientation_value_with` 在朝向不变时直接 return —— 朝向稳定时时间戳停在连接那一刻，`fresh_entry_facts` 几乎每次都判缓存过期、同步补查一次（慢速手速下贴边预热已把结果送到，快速时没有）。这几十到几百毫秒卡在输入线程上，Windows 把手的位移排队，恢复后一次性补发，用户看到的就是卡顿 + 入口后的瞬时高速。修法：新增 `SessionCore::touch_facts`，朝向轮询、`refresh_orientation_blocking` 成功后都刷新时间戳；`enter_captured` 不再同步补查，只用会话缓存的事实（`session.facts()` + `apply_facts`），删掉同步 `prime_pointer` nudge。
- **入口指针先甩到平板底部再 warp 回入口点**：拿不到指针真值时，入口走 230 条 `home_pin` 对角扫角把指针顶到 panel (0,0)；横屏 orientation=1 下 `panel_to_logical` 把 panel (0,0) 映射成逻辑 (0,2135)，也就是**平板底部** —— 指针先瞬移到底部，再 warp 回入口点。修法：删掉扫角。真值分支之外，模型已经对齐过就直接拿模型当起点（`cap.entry model-anchor`），没对齐才走沿边轴重同步（127 计数/条、约 2 倍轴长）。
- **平板→PC 还没贴到边缘就交还（调大 `motion.exit_overflow_px` 只缓解）**：出口的 `at_edge`/`overflow` 全读估计器，而估计器用的是配置的 `px_per_count`（默认 1.0，这类平板实测约 2.4–2.9）—— 真实指针先撞到对侧被 PointerController 夹住、那段计数丢了，模型还在屏内累加；回程时模型先回到入口边。修法：新增**出口门控** `ExitGate`。模型到边且 overflow 达阈值后先暂停转发位移（按键/滚轮照常放行），队列排空并静置 `EXIT_GATE_SETTLE_S`(0.12s) 后读一份**覆盖了最后一条位移报文**的真值：真值在入口边 ±2px 内才交还；不在边上就把模型钉到真值、补发攒下的位移、继续接管；`EXIT_GATE_TIMEOUT_S`(0.45s) 等不到真值才按模型交还。没有真值通道的机型（HarmonyOS）直接走旧路径。
- **快速移动时发送队列无上限增长（像素越落越后、手停后追赶）**：1000Hz 鼠标每秒 1000 个 Raw Input，`drain` 每帧最多 2 条普通移动（250Hz 下 500 条/s），队列原来只丢心跳。修法：`queue_mouse` 把同向、同类、同按键、无滚轮的连续位移合并进队尾一条（单条不超过 `HID_CLAMP`），总位移不丢。

### 新增

- 常数 `EXIT_GATE_TIMEOUT_S`(0.45)、`EXIT_GATE_SETTLE_S`(0.12)、`EXIT_GATE_EDGE_TOL_PX`(2.0)、`EXIT_GATE_RETRY_S`(0.08)。
- Router 调试日志（`PADLEND_ROUTER_DEBUG=1`）新增 `cap.entry model-anchor` / `cap.entry resync` / `cap.exit gate start|truth|retry|timeout|cancel`。

### 验证

- `cargo test`（padlend-core）：624 passed、10 ignored。新增/改写：`entering_capture_uses_cached_facts_without_adb`、`entry_without_truth_resyncs_along_the_entry_edge`、`entry_never_sends_the_home_pin_sweep`、`queue_mouse_coalesces_and_drain_limits_movement`、`exit_gate_keeps_capture_when_truth_is_inside_the_tablet`、`exit_gate_times_out_without_truth`、`exit_gate_cancels_on_button_press`、`touch_facts_keeps_the_cached_facts_usable`。
- npm test：95 passed / 16 files；cargo check（src-tauri）通过。
- **真机回归待做**（本次未连接平板）：快速穿屏的落点、回程是否还提前交还、快速甩动是否还卡顿；看 `cap.entry` 与 `cap.exit gate` 日志。

## [2.6.5] — 2026-12-02

### 修复

- **横屏刚进入平板时落点偏移**：2.6.4 之后用户反馈横屏穿屏的第一下落点不对。根因是 `SessionCore::apply_pointer_truth` 只在 `orientation=0` 时接受 `dumpsys input` 的 `hoveringPointers`，横屏直接丢弃 —— 真值通道看起来可用，实际入口永远拿不到真值，退回 230 条 home_pin 扫角；入口纠偏、出口真值和比例学习在横屏也全部失效。修法：`hoveringPointers` 本来就是**面板坐标**（PITFALLS 38），按朝向转成逻辑显示坐标后再交给估计器：0° 原样、90° 换轴、180° 双轴镜像、270° 反向换轴；转屏时立即作废旧样本，避免下一个入口拿另一坐标系的坐标去 `sync_to`。报文方向不变（相对位移仍按原样发，PITFALLS 38 已确认不需要按旋转取反）。

### 验证

- `cargo test`（padlend-core）：620 passed、10 ignored。新增 `panel_to_logical_handles_all_four_orientations`、`pointer_truth_is_transformed_from_panel_space_in_landscape`（面板 (1167.82,3199) → 逻辑 (3199,967.18)）、`orientation_change_drops_stale_pointer_truth`。
- npm test：95 passed / 16 files；cargo check（src-tauri）通过。
- **真机回归（CGA-W00，横屏）**：PC 光标在 y=755 压左侧边穿入，平板真值 logical (3199,1025.2)，按足迹算出的目标 (3199,1021.5)，误差 3.7px；修复前同一条路径 y 偏约 375px。入口不再退回 230 条 home_pin 扫角。

## [2.6.4] — 2026-12-02

### 变更

- **删掉 motion.warp_gain 配置项（配置页「入口 warp 放大」）**：2.5.7 引入它是为了在系统还不知道入口比例时给一个手工粗投值；2.6.3 起比例由入口纠偏/出口真值实测并按设备 serial 落盘（warp_ratio_state.json），这个旋钮只剩「第一次入口 / 换设备后第一次」的兜底作用，却要求用户为每台设备调一个自己无法验证的数。现在兜底固定为原默认值 1.5（WARP_GAIN_DEFAULT），实测值一到就覆盖；校准流程不再把它归 1。老配置里的 warp_gain 键会被忽略，并在下次保存时移除，其它字段不受影响。
- 同轮审计结论（未删，因为各自服务不同设备/时机，不是重复层）：2.5.1 沿边轴重同步只用于没有指针真值通道的设备（HarmonyOS），2.6.1 的能力分流就是这条分支的开关；2.5.2 的 7 计数/条是 CGA 这类设备唯一可靠的「顶到已知角」方式；2.6.0 的 EntryFix 仍是「还没学到比例」的第一次入口的落点兜底，删掉会让第一次入口裸露。真正冗余的是那个手工增益旋钮，已删除。

### 验证

- cargo test（padlend-core）：617 passed、10 ignored；npm test：95 passed / 16 files；cargo check（src-tauri）通过。配置加载会忽略老文件里的 warp_gain（serde 未知字段），保存后写回不含该键的 motion 段。
## [2.6.3] — 2026-12-02

### 修复

- **穿屏进入平板仍有一次可见的「回拽」（2.6.2 之后的新反馈）**：2.6.2 把模型钉回真值后「乱跳」消失，但每次进入平板仍会先过冲/欠冲、再被入口纠偏拉回一次。根因不是纠偏方向算错，而是**入口 warp 的比例始终没被可靠地测出来**：① 唯一的学习点是入口纠偏读真值，而用户穿屏后往往 0.3s 内就动鼠标，ENTRY_FIX_ARM_GRACE_S 一到纠偏被取消，样本拿不到；② warp_ratio 只存在内存里，重启后第一次入口仍用全局 motion.warp_gain 猜（CGA-W00 配置 1.5 × scale 2.0 = 3.0，实测入口约 4.96 px/计数），于是第一次必偏、靠纠偏硬拉；③ 连接刚建立、UHID 鼠标还没发过位移报文时 Android 没有光标 sprite，入口读不到真值，只能走 230 条 home_pin 扫角，而这类入口原来被当成「起点已知」去学比例，会把 burst_factor 学歪。
- 修法：① 新增**出口学比例** Router::learn_warp_ratio_at_exit：交还前用 fresh_exit_truth 的真值减去入口起点、再减去用户自己的模型位移，反解 warp 的真实 px/计数；入口纠偏已经 sync_to 过就跳过（那份样本已在入口学过），穿屏后立刻移动也能学到。② 比例按设备 serial 落盘到 warp_ratio_state.json（复用 StateStore 原子写），ensure_estimator / apply_facts 在建立事实时载入，serial 变了就清空；重启后第一次入口直接用上次实测值，不再猜。③ 入口拿不到真值时先 prime_pointer 发 1 计数 nudge（约几个像素，用户看不见）让 Android 建立光标 sprite，再补查一次 dumpsys input；拿到真值就不扫角，失败则原样退回 home_pin，HarmonyOS 等无真值通道的设备不发。④ home_pin 入口不再伪造 anchor=(0,0)：扫角不保证精确落地，这个假设会把纠偏倍率算歪；这类入口的比例交给出口路径。⑤ 入口用的是实测比例时，用户一动就立即取消入口纠偏，不再等 0.3s 宽限 —— 宽限期内纠偏读到的是"用户已经走了一段"的真值，会把指针拉回入口点，正是"回拽"的另一半。
- 顺带删掉 2.6.2 起一直报 dead_code 的 set_warp_ratio_for_test。

### 验证

- cargo test（padlend-core）：617 passed、10 ignored。新增 exit_learns_warp_ratio_after_quick_move（穿屏后马上移动，出口仍按 4.96 px/计数 学到比例并落盘）、entry_uses_persisted_warp_ratio（重启后第一次入口直接读落盘比例）、prime_pointer_skips_home_pin_sweep（nudge 建出真值后入口报文 <100，不再 230 条扫角）、exit_learning_subtracts_user_movement（用户沿边轴走了 20 计数，出口仍学回 4.96）、trusted_entry_skips_fix_on_user_move（用落盘比例入口时，用户一动纠偏立即收手）、warp_ratio_persists_per_serial（按 serial 隔离、越界值拒绝）。
- npm test：95 passed / 16 files；cargo check（src-tauri）无警告。
- **真机回归待做**（本次未连接平板）：重启后第一次入口是否还回拽、快速二次穿屏是否还扫角、出口高度是否一致。调试日志 PADLEND_ROUTER_DEBUG=1，关注 cap.entry prime、cap.warp_ratio load、cap.warp_ratio exit、cap.fix ok。
## [2.6.2] — 2026-12-02

### 修复

- **穿屏后鼠标落点与画布上的设备位置对不上、光标在屏幕上跳（2.5.0 以来的老问题）**：根因不是几何公式，而是系统里同时存在两个绝对位置——估计器模型与平板真实指针——却没有任何一条路径保证它们相等。入口 `warp_to_calibrated` 发完报文无条件把目标写进模型（`router.rs` 的 `self.x = tx; self.y = ty`），入口纠偏每补一批又把计数 `feed` 进同一个模型；出口 `along`、`at_edge`、溢出判断全读这个模型，而接管期间 `sync_pointer_truth` 直接返回——模型从入口起就和真实指针分叉。修法：① **出口**：新增 `SessionPort::fresh_exit_truth`，交还前先看缓存真值，缓存被自己最后一帧位移报文作废（`note_pointer_moved`）就同步补跑一次 `dumpsys input`（有界 `EXIT_TRUTH_SYNC_S`=0.25s，只在出口一次），先把模型 `sync_to` 真实指针再算 `along`；无真值通道的机型（HarmonyOS）不跑 adb。② **入口**：`fresh_entry_facts` 同时检查 facts 年龄与指针真值新鲜度（真值被我们自己的报文作废时也补查），有真值就不再走 230 条归零扫屏；入口从真值出发时，用 burst 后的第一份真值反解这台设备在入口节奏下的真实 px/计数（`warp_ratio`，排除用户自己贡献的计数、撞边不学），下一次 warp 直接按 `ratio / xscale` 折算，不再用全局 `warp_gain` 猜；纠偏每读到一份新真值先 `sync_to` 再累计位移；新一次连接会清掉上一台设备的比例。

### 验证

- `cargo test`（padlend-core）：611 passed、10 ignored。新增 `exit_landing_uses_pointer_truth_when_available`、`fresh_exit_truth_refreshes_after_our_own_reports`、`entry_learns_warp_ratio_from_truth`；改写 `entry_fix_pulls_pointer_toward_truth_after_burst`，断言模型先对齐真值再纠偏。入口比例按 CGA-W00 实测的 4.96 px/计数 模拟并通过。
- **真机回归待做**（本次未连接平板）：重点看 CGA-W00 快速二次穿屏（真值必然被自己报文作废）是否还扫地、出口光标高度是否与推出位置一致、入口落点是否一次到位。

## [2.6.1] — 2026-12-02

### 修复

- **华为 LIO-AN00（HarmonyOS）穿屏时指针先甩到左上角**：2.6.0 把「没采到光标真值」当成「这台设备有真值、只是暂时没采到」，入口于是走归零扫屏（173 条对角小报文把指针拖到 (0,0) 再 warp），而 2.5.x 的沿边轴重同步只要 19 条；更糟的是纠偏闭环在这类设备上永远等不到 `hoveringPointers`（HarmonyOS 不 dump `CursorStatesByDisplay`），每 0.12s 叫醒朝向线程跑一整份 `dumpsys input`，空转满 3s 才放弃。修法：① 会话侧新增 `pointer_truth_capable`（按 dumpsys 里有没有 `CursorStatesByDisplay` 判定，注意 HONOR 有、HarmonyOS 没有）；② `enter_captured` 三分支：有真值 → 对齐真值，无真值但设备支持 → 归零扫屏 + 闭环，**设备不支持 → 回到 2.5.1 的沿边轴重同步**；③ 不支持的设备不再登记纠偏（一行 `cap.fix skip no-truth` 收手）；④ 支持真值的设备补查最多 4 次，之后直接停，避免朝向线程陪着空转。实测 LIO-AN00：`cap.entry resync=19` / `cap.start reports=70` / 一行 `cap.fix skip no-truth`（修复前 `reports=232 resync=173` + 25 行 `cap.fix wait truth`）；CGA-W00 回归 `cap.fix ok err=(0.0,-2.3)`。

### 新增

- 单测 `entry_without_pointer_truth_uses_along_resync`：锁住「无真值设备不得走归零扫屏、不得登记纠偏」。

## [2.6.0] — 2026-12-02

### 修复

- **CGA-W00 穿屏入口先出现在中间、再跳到屏幕最底**：入口 burst 是开环的（沿边轴重同步 → warp → 垂直轴顶边），而 HONOR CGA-W00 的 PointerController 会把“计数大、间隔近”的报文串当成一次高速甩动：7 计数/条在 25–60ms 间隔下是精确的 2.68 px/计数，但入口那样**每帧 4 条连发**会放大到 1.8–2.6 倍，127 计数更夸张。“顶到边再算”的前提在真机上不成立，warp 从错误起点出发，落点飘到另一端（实测 1548px 的计划走了 3044px）。修法：① `motion.warp_gain` 把入口 warp 的放大比例参数化（CGA-W00 实测 2.0，LIO-AN00 默认 1.5）；② 新增入口落点闭环 `EntryFix`：burst 排空、静 `ENTRY_FIX_SETTLE_S`(0.25s) 后读 `dumpsys input` 的 `hoveringPointers` 真值，按残差补小报文（0.06s 一条、最多 8 条、窗口 3s），收敛到 8px 内收手；③ 倍率未知且残差大时先走 1/3 的探针批，避免一次补满冲到对面边；④ 用户自己动鼠标立刻取消（穿屏那一拨留 0.3s 宽限）；⑤ 真值采样要求“朝向正立 + 比最后一次位移更新”，会话侧新增 `request_pointer_refresh()` 叫醒朝向线程补查（0.15s 节流），`POINTER_FACT_MAX_AGE_S` 3s → 8s。实测：无真值入口 `(0,0) → (2069,2040) → (2069,1533) → (2134,1651)`（目标 1651，误差 0.8px）；有真值入口 burst 只 5 条报文、误差 0.2px。
- **USB 连过一次之后，关掉 USB 调试就再也发现不了那台平板的无线端口**：自动发现只遍历“记录里的无线端点”，只剩 USB 端点的记录没有发现目标；`should_auto_relocate` 又只在当前 serial 是无线端点时才动作（硬件序列号不进这条路）。修法：① `discovery_targets` 把 USB-only 记录也列成目标，按硬件序列号匹配 mDNS，锚点用历史无线 IP 或该 MAC 的 ARP；② 新增端口扫描兜底 `scan_wireless_port`（只扫已知 IP 的临时端口段，TCP + adb 握手成功才算）；③ USB 刚掉线立刻扫一次、之后每分钟补扫；④ USB 在线时仍保持 USB 优先；⑤ 无线端点沿用“启动自动连接”开关，USB 端点不看它。
- **大计数报文串的写节奏**：`MAX_BATCH` 8 → 1 并新增 `SEND_PACE_S`(2ms)，避免一次 write 把 8 条报文背靠背塞进平板 evdev 的 8 packet 环形缓冲（丢包且发送端照旧记账）。

### 新增

- 配置项 `motion.warp_gain`（1.0–3.0，默认 1.5）：入口 warp 的放大比例，配置页「入口 warp 放大」；校准完成后自动置 1.0。
- Router 调试日志（`PADLEND_ROUTER_DEBUG=1`）新增 `cap.truth` / `cap.entry` / `cap.fix plan|ok|stop` / `cap.factor`，入口落点问题可只用日志定位。

## [2.5.6] — 2026-12-01

### 修复

- **转屏后立刻穿屏，入口落在错误的那条边**：入口几何按 `facts.width/height` 算，而这份事实只由
  朝向轮询更新（空闲 15s、接管 60s；查询失败还会 ×4 退避到 60s / 240s）。用户转屏后 1–2s 内压线时，
  引擎仍按转屏前的宽高取边，表现为「从 Windows 右侧滑入，平板指针却出现在屏幕上方」。实测
  16:53:02 与 16:53:43 两次 `cap.start` 的入口点分别是 `(2135, 1698)` / `(2135, 2876)` ——
  x 恒为竖屏宽 −1，而当时 Display 0 已经是 3200×2136（ROT_270）。修法：① 空闲轮询 15s → 5s；
  ② 查询失败的退避上限统一压到 30s；③ 新增 `SessionPort::refresh_orientation()`，Router 在光标
  朝贴边方向移动、且进入边线 320px 以内时提前叫醒朝向线程（会话侧 2.5s 节流），等 ARMING
  累计到 200px 真正压线时结果通常已经回来；④ 预热只给 100–200ms 提前量，转屏后 1s 内就压线仍会
  用旧事实，所以进入 CAPTURED 之前再加一道有界补查：`SessionPort::fresh_facts(max_age, timeout)`
  发现事实比 1.5s 旧就同步跑一次 `dumpsys input`（超时 0.4s，拿不到就按旧事实继续），够新则直接用
  缓存、不跑 adb。补查是一次性的、只在入口那一下发生，不是 PITFALLS 26 那种常态轮询。会话侧补查
  时**不回调** Router（`apply_orientation_quiet`）：此时 Router 正持着 Inner 锁，事实回调会走
  `on_session_facts` 再锁一次 Inner，同一线程重入 std::sync::Mutex 就是死锁；朝向事件改由
  `enter_captured` 自己补发 `RouterEvent::Orientation`。
- **首次安装后连不上无线设备，退出重开就好**：会话在「选完设备」时就把设备事实写成 `Some`，
  而启动失败（推 jar / `adb forward` / 控制握手）的清理分支只调 `teardown()`、**不清事实**；
  Router 的 `connect_attempt` 读到残留事实就去 `reconnect()`，重连见「未启动」直接回 `Ok(None)`，
  于是每一轮都以「连接后健康检查失败（E101）」收尾、**再也不调 `start()`**，只能退出重开
  （`stop()` 才清事实）。首装第一次连接恰好赶上旧 forward 未释放、平板刚授权这类瞬时失败，
  就会整场坏掉；而 `devices.connect` 只会空等到 30s 再回一句「请确认 USB 调试已授权」，
  与真实原因无关，界面就是一直转圈。修法：① 启动失败分支 `set_facts(None)`；② `connect_attempt`
  在事实残留但会话未启动时重新 `start()`（新增 `SessionPort::started()`），`reconnect()` 返回
  `Ok(None)` 且未启动时同样回落；③ Router 记录最近一次连接失败（`ConnectFailure` /
  `connect_failure_seq` / `connect_failure_since`），`devices.connect` 只看本次请求之后的新失败，
  同一个确定性失败码（E100/E101）连续两次就提前收尾，返回真实原因 + 可操作提示；④ 用户点「连接」
  后的头 8 次重试走快速窗口（最长 2s，`FAST_RETRY_ATTEMPTS` / `FAST_RETRY_INTERVAL_S`），
  不再让 1/2/4/8/16s 的阶梯把 30s 窗口耗在等待上；⑤ 失败时还原 `device.serial`，避免把连不上的
  地址留在配置里污染下次启动的自动连接；⑥ `devices.add` 不再吞掉 `adb pair` / `adb connect` 的结果：
  配对码过期、把「配对端口」当连接端口这类错误直接显示在弹窗里，而且只有网络地址才 pre-connect
  （USB 序列号仍走 USB 路径）。

### 验证

- `cargo test`（padlend-core）：588 passed、10 ignored。新增
  `prewarm_orientation_fires_when_approaching_the_tablet_edge`、
  `prewarm_orientation_ignores_sideways_awayward_and_far_moves`、
  `entering_capture_refreshes_stale_facts_before_the_burst`、
  `refresh_orientation_raises_the_wake_and_throttles`、
  `fresh_facts_resyncs_orientation_when_the_cache_is_old`、
  `fresh_facts_does_not_invoke_the_facts_callback`（补查路径不回调，见 PITFALLS 39 的死锁说明）；
  首连修复：`failed_start_clears_stale_facts`（启动失败必须清事实，去掉修法该用例即失败）、
  `connect_failure_is_recorded_and_cleared`、`early_retries_after_user_connect_are_fast`、
  `definitive_failure_codes_and_hints`。
- 复现路径（转屏后 1s 内压线）仍需真机确认：转屏 → 立刻把鼠标推到贴边，入口应落在与推入高度一致的位置。
- 首连用探针（真实引擎 + 真平板 192.168.66.73:37825，`--serve --no-hooks`）实测：连不上的地址
  `devices.add` 2.4s 返回真实原因（修复前 34.9s + 一句无关的「连接超时」）；`devices.connect`
  7.5s 返回「连接失败（E101）：…端口不可达」（修复前空转 30s）。用本地占住端口的场景复现
  「启动失败后不再重试」：修复前第 2、3 轮直接报 E101「连接后健康检查失败」且 stderr 里没有任何
  `start()` 日志；修复后每轮都真的重启，端口释放后 22.3s 自动连上，不再需要重开软件。

## [2.5.5] — 2026-12-01

### 修复

- **转屏后穿屏落点镜像、进入后指针反向（更正 2.5.4）**：2.5.4 把 `adb shell dumpsys input` 里的
  `hoveringPointers` 当成逻辑坐标，据此在发送出口按 `facts.orientation` 又乘了一次显示变换。
  实测那串数字是**面板坐标**：用户看到的光标是它的镜像 `(W-1-x, H-1-y)` —— 平台施加相对报文时
  乘 M、绘制光标时又乘 M 的逆，两者相消。多转一次的后果就是整块指针被镜像：从 Windows 左下穿屏、
  平板指针出现在右上，进入后鼠标往右推、指针往左跑。2.5.5 删掉 `rotate_delta()`，
  `send_mouse_message` 原样发出 dx/dy，模型、几何、报文全部留在逻辑坐标。
- **转屏丢标定值**：`apply_facts` 重建估计器改用 `model_scale()`（2.5.4 已修，本次补回归测试
  `rotation_keeps_calibrated_px_per_count`）。

### 保留（2.5.4 已合入，本次未改）

- 布局页按在画布空白处平移视野，只有按在平板本体上才拖动设备。
- 卸载勾选「删除应用数据」时清掉 `%APPDATA%\PadLend` 与 `%LOCALAPPDATA%\PadLend`。
- 首装默认 `device.auto_connect = false`、`ui.close_to_tray = true`。

### 验证

- `cargo test`（padlend-core）：578 passed、10 ignored（`captured_reports_ignore_display_rotation`
  取代 2.5.4 的两个旋转移位用例）；`npm test -- --run`：95 passed / 16 files。
- 真机（CGA-W00，2136×3200，`orientation=2`）：`getevent -lt /dev/input/event12` 抓到的计数与
  模型一致；驱动读数到面板 (120,120) 后左键点击，光点落在屏幕 (2016,3020)；面板 (443,2900) 的
  点击落在 (1692,280) —— 两者恒为镜像，证明出口不能再转。

## [2.5.4] — 2026-12-01

### 修复

- **转屏后穿屏落点镜像、进入瞬间指针跳走**：UHID 鼠标是相对设备，Android `PointerController`
  会先按 Viewport 的 `Transform::ROT_n` 把面板坐标逆映射成逻辑坐标再施加，而引擎一直按
  「Windows 屏幕方向 = 平板逻辑方向」下发。转过 180° 的设备上，从 Windows 左下穿屏，平板指针
  出现在右上（两轴都取反的点反射）。新增 `rotate_delta()`，在发送队列唯一出口
  `send_mouse_message` 按 `facts.orientation` 旋转 dx/dy（0 / 90 / 180 / 270），位移为 0 的
  心跳与松键报文不变。同时 `apply_facts` 重建估计器改用 `model_scale()`：转屏不再把标定的
  `motion.px_per_count`（实测 2.0）换回设备 xscale（1.312），入口 resync / pin 的 burst 长度也
  恢复正常（实机同一布局 resync 39→26、pin 13→9）。
- **布局页点一下空白就把平板吸过去**：画布空白处按下现在平移视野（`grab` / `grabbing` 光标），
  只有按在平板本体上才拖动设备；Shift 仍可把拖动限制在吸附轴上。
- **卸载时勾选「删除应用数据」清不干净**：NSIS 模板只删 `com.padlend.desktop`（WebView2 缓存），
  PadLend 自己的 `%APPDATA%\PadLend`（`config.yaml`、`devices.json`、标定状态与日志）和
  `%LOCALAPPDATA%\PadLend`（安装目录、`service.log` / `shell.log` / `*.bak-*`）都会留下，
  重装后原样读回。新增 `NSIS_HOOK_POSTUNINSTALL`：只在勾选了「删除应用数据」且不是升级时
  `RmDir /r /REBOOTOK` 清这两处，安装目录被改到别的位置时一并清掉（先排除盘符根）。另加
  `NSIS_HOOK_PREUNINSTALL`，卸载前先收掉安装目录里的 adb，避免 `vendor\adb` 被占用导致删不干净。

### 改进

- **首装默认值**：`device.auto_connect` 默认 `false`（打开软件不再自动连接上次的设备），
  `ui.close_to_tray` 默认 `true`（关闭窗口收进托盘继续运行）。已保存配置的老用户不受影响，
  设置页里仍可随时改。

### 验证

- `cargo test`（padlend-core）：579 passed、10 ignored（新增 `rotate_delta_follows_display_rotation`、
  `captured_reports_invert_on_rotated_display`、`rotation_keeps_calibrated_px_per_count`）；
  rawinput 1、tablet 5。
- `npm test -- --run`：95 passed / 16 files。
- 安装器：`makensis` 重新编译 `target/release/nsis/x64/installer.nsi` 通过（只剩既有的
  6000（`$'` 转义）与 6040（语言串）警告）。
- 真机：`orientation=2` 的位移取反已在 CGA-W00 上实测（发 +50 计数、指针 −99 px；+60 → −121 px），
  入口 resync / pin 的 counts 变化是从 `service.log` 的 `cap.start` 反推的；四个方向的穿屏落点
  整体回归待发布前复测。90° / 270° 目前没有真机数据。
- 本地构建：`dist/PadLend-2.5.4-setup.exe`（5,962,619 B）、`PadLend-2.5.4-win64.zip`
  （7,954,252 B）、`SHA256SUMS.txt`；安装器文件版本 2.5.4。

## [2.5.3] — 2026-11-29

### 改进

- **布局页初始视野太近，显示器压满画布**：「显示全部」以前只加 6% 的固定留白，而且视野框
  宽高比和画布不一致（靠 `preserveAspectRatio=meet` 居中），单显示器在宽画布上会占到画布
  高度的约 80%。新增 `fitBox()`（`src/lib/geometry.ts`）：视野框与画布同宽高比，内容在受限
  方向只占 `FIT_COVERAGE = 0.5` 并居中，四周各留约 25%；「显示全部」、Ctrl+0 与初始进入走
  同一套。以 2560×1600 缩放 150% + 竖屏平板 1176×2400@50% 为例，显示器占画布高度从 81% 降到
  50%、宽度 61% → 37%。
- **显示器文字顶左对齐、平板居中，排版不统一**：显示器名与分辨率原来固定在屏幕左上角
  （+110/+190），平板信息却在设备框中心，缩小后看着像两套东西。现在显示器文字也居中
  （`text-anchor: middle`，标题在中心上方 26、元信息在下方 120，与平板同比例）。
- **画布尺寸变了视野不跟随**：窗口缩放/最大化、平板首次出现时，如果用户还没用滚轮缩放过
  也没平移过，`ResizeObserver` 会按新画布比例重铺一次；一旦手动调整过（`viewDirtyRef`），
  就不再抢视野。拖动平板过程中不会重排。

### 验证

- `npm run typecheck` 通过；`npm test -- --run`：95 passed / 16 files（`fitBox` 新增 3 个用例，
  替换掉已删除的 `padded` 用例）。
- `cargo test`（padlend-core）：576 passed、10 ignored；rawinput 1、tablet 5；`src-tauri`
  9 passed、2 ignored。
- 本地构建：`dist/PadLend-2.5.3-setup.exe`（5,958,702 B）、`PadLend-2.5.3-win64.zip`
  （7,953,986 B）、`SHA256SUMS.txt`；安装器文件版本 2.5.3。

## [2.5.2] — 2026-11-29

### 修复

- **退出后自带 adb server 一直驻留，升级安装时文件被占用**：`Adb::kill_server` 早就存在，
  但生产代码从没调用过；现在 `Engine::shutdown` 在释放 adb 连接后调用它，只杀
  `server_ownership() == Some(true)`（即本次由 PadLend 拉起的）server，并把超时从
  8 s 收到 2 s，避免外壳 8 s 退出预算被吃掉。旧版本已经泄漏的 server 由安装器兜底：
  NSIS `NSIS_HOOK_PREINSTALL` 只杀 `$INSTDIR` 下的 adb 进程，不动 Android SDK / 其他工具的
  adb server。
- **设备缩小后标签文字伸出设备框**：标签字号原来固定 `140px` / `104px`，50% 的手机
  （1176×2400 → 画布 588×1200）放不下。新增 `tabletUiScale(footprint, device)`，按
  「画布足迹 / 设备像素」缩放标签字号、行距、挂接圆点半径、圆角与描边；字号随设备一起
  变小/变大，不再溢出。
- **入口 warp 在 Android 指针加速下过冲/回弹（2.5.2 补）**：自动穿屏的入口以前用
  127 counts/包、4 包/帧的相对报文模拟绝对定位；LIO-AN00（1176×2400，xscale=2）实测
  Android PointerVelocityControl 会把连续位移加速：1 count/包只有 0.71 倍、2 count 约
  1.12 倍、3 count 及以上饱和到 1.5 倍，旧的 127 大包会把 68px 的入口打成 452px。
  新增 `CursorEstimator::warp_to_calibrated`：固定 7 counts/包（高于饱和阈值），
  按 `scale × 1.5` 折算总 counts，发完直接把估计器落到目标点；只在自动入口使用，
  手动接管保持旧报文序列以不改变 fixture。真机入口 5 个落点误差从 −317~+321px 收到
  ≤13px；普通相对移动和反向退出不变。这不是「初速度补偿」：没有初速度变量，
  问题是 Android 的加速曲线与模型 2px/count 不一致。

### 验证

- `cargo test`（padlend-core）：576 passed、10 ignored（新增
  `calibrated_entry_warp_matches_android_saturated_ratio`）；rawinput 1、tablet 5；`src-tauri`
  9 passed、2 ignored。
- `npm test -- --run`：92 passed / 16 files（新增 `tabletUiScale` 用例）。
- 本地构建：`dist/PadLend-2.5.2-setup.exe`（5,957,382 B）、
  `PadLend-2.5.2-win64.zip`（7,953,574 B）、`SHA256SUMS.txt`；安装器文件版本 2.5.2。
- 真机穿越（USB LIO-AN00，left/right edge，scale 0.5）：自动入口 target
  91/691/1291/1891/2291，实际 89.5/689.5/1298/1891/2297.5（left）与 61.5/689.5/1301/1891.5/2290.5
  （right，最上点受顶边夹紧影响）；普通输入入口 target 1091 → 1088.5，PC +100px → 平板 +75px，
  反向回 1088.5，推到 2371–2399 到底。手动接管报文序列未变，5 个 fixture 场景逐报文一致。
- 最小化复测（2.5.2 core + 真实 desktop 外壳，`IsIconic=True`）：从右边缘注入仍触发
  `cap.start edge=right manual=false point=(0,1091)`，遮罩 `visible=true topmost=[true]`；
  代码层未找到最小化会阻断采集的路径，结合 2.5.1 的沿边重同步与本次入口标定，之前的
  “最小化后不能穿越”更像入口落点错误导致的误判。若仍复现，按 PITFALLS §37 抓
  `arm.skip`/`cap.start` 行。

## [2.5.1] — 2026-11-29

### 修复

- **从 Windows 穿到平板时，落点偶发上下颠倒**：入口以前只把**法线轴**顶到平板边上，
  **沿边轴**完全依赖 `CursorEstimator` 的历史累计位置。估计器在旋转复位、指针校准、
  evdev 丢包或真实 px/count 与模型不一致时会漂移，warp 便按错误起点发出沿边距离——
  表现为「从屏幕上方穿过去，平板指针却出现在下方」，且是否出现取决于漂移方向，所以偶发。
  现在入口在 warp 前先用 `resync_along_reports` 把沿边轴压到最近的已知边（2 倍屏宽的
  burst，到边由 PointerController 夹住），把估计器 reset 到该边，再 warp 到入口；
  法线轴仍由入口 pin 顶满。手动接管（Ctrl+Ctrl / 托盘）保持原报文序列，不重同步。
- 这不是「初速度」问题：PadLend 没有初速度补偿，穿越瞬间的 PC 相对增量不转发；
  用户感到的「初速度」是入口 warp 的 127 counts/包、4 包/帧 burst，它放大 Android
  指针加速/比例偏差，但直接原因是沿边轴没有已知起点。

### 排查（未改代码）

- **最小化到任务栏后无法穿越**在代码层未复现：`ShowWindow(SW_MINIMIZE)` 且
  `IsIconic=True` 时，底边注入相对位移仍能触发 `raw.seen` / `arm.start`，连续推动后
  `cap.start edge=bottom manual=false`，遮罩 `visible=true`、`clip=(0,1599,2560,1600)`、
  `topmost=[true]`。现场同时存在平板会话每 ~7 s 一次的 E106（控制通道 EOF），
  且另一台电脑正通过 UU Remote 连着平板；这更可能让用户「看不到平板指针动」。
  请断开另一台电脑后复测；若仍复现，提供 service.log 中 `arm.skip` / `arm.fail` /
  `cap.start` 行即可继续定位。

### 验证

- `cargo test --lib`：575 passed、10 ignored；新增
  `entry_resyncs_along_axis_to_nearest_edge`、`along_resync_recovers_a_bottom_stuck_pointer`。
- `fixture_scenarios_replay_identically` 的 5 个 manual 场景逐条报文不变。
- 本次只改 Rust 引擎，前端无改动；真机验证建议用左右边布局（问题在沿边轴，底边布局只看 x）。
- 真机（2.5.1，最小化 `IsIconic=True`）：底边注入仍触发 `cap.start reports=33 resync=26`，
  报文先沿 x 推到右边缘再回入口，未崩溃；平板上指针的实际落点因 UU Remote 抢占屏幕未能目视确认。
- 本地构建：`dist/PadLend-2.5.1-setup.exe`（5.68 MB）、`PadLend-2.5.1-win64.zip`（7.58 MB），
  `SHA256SUMS.txt` 已生成；安装器文件版本 2.5.1。

## [2.5.0] — 2026-11-29

### 变更

- **布局页可以缩放平板了**：右键平板 →「缩放」选 50% / 75% / 100% / 125% / 150%，或
  「自定义…」输入百分比（10%–400%）。缩放只改「平板在桌面上占多大」，不改设备分辨率；
  画布上看到多大，实际能穿过的触发带就多长——解决「3K 平板在画布上比显示器还大」
  （13" 3K 平板竖放在 1440p 显示器旁，画布比例 2.22 倍，物理比例只有 0.84 倍，建议 ~38%）。
  改动只进预览，点「保存布局」才写盘；缩放比例横竖屏共用，保存时同步另一方向已有存档。
- **删除「对齐方式」（等比 / 居中 / 1:1）**：这个字段只在配置、校验和菜单里出现，几何函数
  从未读过它（tablet_rect / tablet_entry_point / tablet_exit_point 都不看 align）。现在
  配置字段、Align 枚举、右键三项、前端类型与校验一起删除；旧配置里的 align 会被忽略，
  scale 缺省 1.0，行为与旧版 1:1 逐像素一致。
- **穿越改为按足迹等比映射**：足迹 = round(设备像素 × scale)，取整只做一次；入口
  (pc − rect) / s、出口 rect + tablet × s，s = 足迹 / 设备。触发带、入口落点、出口
  落点、遮挡条全部读同一份足迹，scale = 1 时与 2.4.0 完全一致。
- **画布右键菜单删掉「测试穿越」**：手动接管/交还仍可从主界面菜单、托盘和快捷键使用，只是
  不在布局画布上重复放一个入口。
- **删除死代码**：win/desktop.rs 里已无调用方的 pc_to_tablet_along / tablet_to_pc_along
  与对应测试一并删除，沿边映射只保留 logic/geometry.rs 一份实现。

### 验证

- cargo test --manifest-path padlend-core\Cargo.toml：579 passed、10 ignored（新增
  footprint_size_rounds_once_and_clamps、tablet_footprint_scales_the_rect、
  tablet_entry_point_scales_with_footprint、entry_exit_round_trip_at_every_scale、
  device_coordinates_are_scale_invariant、placement_rejects_out_of_range_scale、
  layouts_set_scale_syncs_only_existing_bucket）。
- npm test：91 passed（16 个测试文件），新增「scale 只改桌面足迹」「scale 越界夹紧」两组。
- 夹具机械改写：config_cases.json / config_default_saved.yaml /
  config_mutated_saved.yaml 里的 align 全部替换为 scale，repair 文案改为
  placement.scale=… 越界，已夹紧到 [0.1,4.0]。
- 设计文档见 docs/DESIGN_LAYOUT_SCALE.md（含实现记录与偏差说明）。
- 本地构建：dist/PadLend-2.5.0-setup.exe（5.68 MB）与 PadLend-2.5.0-win64.zip（7.58 MB），
  SHA256SUMS.txt 已生成；安装器文件版本 2.5.0。

## [2.4.0] — 2026-11-25

### 变更

- **首次设置向导只接受 USB 数据线**：向导第一步只统计 USB 设备，`adb devices` 里只有无线调试地址时明确提示“无线调试不能完成首次添加”，不再把无线设备当成可继续的平板；向导文案也同步标成“连接平板（USB）”。
- **「从列表移除」会先断开在线设备**：要移除的设备正在接管时先停会话、清空连接事实，再删除设备记录；在线无线设备还会逐条 `adb disconnect`，避免记录删了、设备还挂在 `adb devices` 里。仍在线的 USB 设备会以未记忆行继续显示（数据线还在，用户仍可点连接）。“一台设备只占一行……”这段说明已从设备列表移除。
- **设置页「平板快捷键」移到右列**：放在「杂项」下方，左列只保留鼠标、键盘、快捷键。
- **触发阈值 / 穿回阈值上限改为 1000 px**（原 200 / 120 px），滑条与数值输入范围一致。

### 验证

- `npx vitest run`：89 passed（16 个测试文件）。
- `cargo test --manifest-path padlend-core\Cargo.toml`：573 passed、10 ignored。
- `npm run build`（tsc + vite）通过；新增 `devices_remove_disconnects_online_wireless_then_forgets_it`、`usb_online_serials_ignores_wireless_devices` 并更新向导用例。

## [2.3.2] — 2026-11-23

### 修复

- **平板声音转发正常，电脑却没有声音：本应用被 Windows 音量合成器单独静音了**。用户报告
  「平板的声音转到电脑没有声音」，但整条链路其实全绿：`shell.log` 里 40 ms 水位稳定、
  欠载几乎不增长，引擎侧 AudioRelay「已转发 7135232 字节」，输出设备是默认扬声器。用 WASAPI
  会话枚举探测默认端点才发现：`padlend-desktop`（pid 43916）的音频会话
  `ISimpleAudioVolume::GetMute() = true`，而同一会话的 `IAudioMeterInformation` 峰值在
  0.27–0.41 之间跳动——音频一直在正常渲染，只是 Windows 把这一路静音了。音量合成器的
  per-app 静音按「输出设备 + exe」持久化，用户点过一次小喇叭之后每次启动都无声，而
  PadLend 自己看不出任何异常。现在每次打开 / 重建输出流之后枚举本进程的音频会话，静音就
  自动恢复并在 `shell.log` 留一行记录；音量被调到 0% 只提示、不擅自改。详见
  `docs/PITFALLS.md` 34。

### 验证

- `src-tauri` `cargo test audio::` 全绿（8 passed），新增
  `mute_scan_stops_when_the_session_shows_up`（补查轮数封顶）。
- 真机用例 `unmute_own_session_restores_a_muted_session`（`#[ignore]`，需要真实音频设备）
  在本机跑通：起一条输出流 → 在合成器里把本进程会话静音 → 被测函数恢复 → `GetMute()` 变回
  假。回归命令：`cargo test unmute_own_session -- --ignored`。
- 现场：取消静音后峰值 0.26–0.41、合成器 `mute=False`，用户确认出声。

> 2.3.1 的 40 ms 水位优化在 2.3.0 之后没有单独发过版，本次 2.3.2 一并提供。

## [2.3.1] — 2026-11-21

### 优化

- **平板声音的延迟从 ~100 ms 降到 ~40 ms**：电脑端预缓冲原本是固定 100 ms
  （`TARGET_FRAMES = 4_800`），且没有时钟补偿——平板与声卡是两个独立晶振，几十 ppm 的偏差
  会让水位一路漂到 1 s 才丢样本（延迟越听越大），或反向耗尽后永久贴边爆音。现在起播水位
  40 ms，欠载一次上调 10 ms、连续 30 s 无欠载再降 5 ms（20–120 ms）；时钟差用 ±0.5% 的
  步长修正吃掉，超过目标 60 ms 的突发直接丢最旧样本并淡入。同时把 i16→f32 转换移出互斥锁，
  输出回调不会再因为 try_lock 失败而静音整个周期。`shell.log` 每 10 s 输出一行缓冲水位，
  便于真机复核。详见 `docs/PITFALLS.md` 33。

### 验证

- `src-tauri` `cargo test audio::` 全绿（7 passed）：40 ms 起播水位、比例修正收敛、
  死区与钳位、欠载抬升与半水位恢复、突发硬丢、跨采样率重定时。

## [2.3.0] — 2026-11-21

### 修复

- **丢一次鼠标「抬起」之后，鼠标再也穿不回电脑、平板上还点不动**：按键状态是 Raw Input
  的粘性位图（`RI_MOUSE_BUTTON_n_DOWN` 置位、`_UP` 清位），而这条链路没有任何物理真值
  可以核对——锁屏、休眠唤醒、设备重连会切走输入桌面，此时发生的抬起永远不送达，位图就
  永久停在按下状态。后果是连锁的：路由的出口判定是「有键按住就不评估出口」，于是鼠标推
  进平板后往上推到底也回不来；同一份状态又让进入接管时把平板侧按键静默
  （`neutral_until_release`），平板上连点击都没有反应；只有重启引擎才能恢复。现在引擎用
  `win/buttons.rs` 读 `GetAsyncKeyState` 的高位判断按键此刻是否真的按住，
  `reconcile_sticky = sticky & physical` **只清位、绝不凭空造出按下**。这是 Rust 端口
  （80cc63c）以来就有的缺陷，不是 2.2.x 引入的回归。
- **平板上「点两下才算一下」**：上一条的位图卡在按下时，平板侧一直处于拖拽态；用户紧接
  着按下左键，位图从 `0x01` 到 `0x01` 没有变化，路由按「按键未变」不补发按键帧，这一次
  按下**根本没送到平板**——看起来就是第一下被吃掉。第一次的修法只在「读位图」时顺带校正
  （200ms 节流，而且只有鼠标在动、路由真的去读位图时才触发），卡住的窗口足够长到吃掉一
  整次点击。现在把校正改成**独立的 20ms 看门狗**：位图非零就与物理状态比对，清掉的位立刻
  以 `RawDelta{dx:0,dy:0,buttons:healed}` 交给路由，不必等下一次鼠标移动；同时**带按键变化
  的报文直接信任报文本身**，不再拿 `GetAsyncKeyState` 复核，避免几毫秒的时序差把刚按下的
  那一键剪掉。排障时设 `PADLEND_RAW_DEBUG=1` 可按设备名打印
  `[engine] raw.btn dev=… abs=… flags=0x… mask=0x… phys=0x…`（本机有 8 个鼠标类设备，含
  两个 VHF 虚拟鼠标与 Zako Virtual Mouse，它们与真实鼠标共用同一份位图）。

### 验证

- `padlend-core` `cargo test` 全绿（565 passed / 10 ignored）；新增粘性位图回归用例：
  `sticky_buttons_follow_down_and_up`、`sticky_buttons_stay_stuck_without_the_up_packet`
  （丢抬起 → 位图卡死，即本 bug 的现场）、`heal_clears_only_physically_released_buttons`、
  `heal_keeps_a_real_hold_and_never_invents_presses`、`packet_that_carries_a_button_change_is_trusted`
  （带按键变化的报文不被物理复核剪掉）、`plain_movement_packet_heals_a_lost_up`、
  `watchdog_heal_ignores_the_packet_throttle`，以及 `win/buttons.rs` 的位图拼装与
  `reconcile_only_clears_bits`。另补上下边出口用例
  `top_edge_exit_works_when_tablet_hangs_below_the_monitor`（平板在显示器下方时，
  穿回走平板顶边；过去出口用例只有右边缘）。
- 真机（平板在显示器下方，`edge: bottom`）：修改后连续使用，穿回与平板点击均正常；
  丢抬起再发生时 `service.log` 会出现 `[engine] buttons.healed`，点击不再被吃掉。

## [2.2.2] — 2026-11-20

### 修复

- **平板声音不跟随系统输出设备切换**：转发开始时把 cpal 流开在当时的默认输出设备上
  直到连接结束——插上耳机（Windows 把默认设备切到耳机，其它应用都跟着切）平板声音
  仍从扬声器出来；反过来拔掉耳机（默认设备回到扬声器）流挂在已消失的耳机端点上一路
  静音。现在每条连接由独立的渲染线程持有输出流：用 MMDeviceEnumerator 的**端点 ID**
  当设备身份（同名设备也不会认错），注册 `IMMNotificationClient` 在默认设备切换 /
  端点增删时即时跟随，另有 500ms 轮询兜底；端点变化先停旧流再开新流（避免两设备
  同播），TCP 读循环与 PCM 缓冲原样保留——换设备不断流，跨采样率只调插值步长。
  打开设备失败（被独占等）改为下周期自动重试，不再放弃整条转发；输出回调报错同样
  触发重建。COM 初始化或事件订阅失败时降级为按设备名轮询。

> 本次发布同时包含未单独发版的 2.2.1：托盘/快捷方式二次启动能正确还原最小化窗口、
> `PADLEND_SERVICE_CMD` 与 `PADLEND_SIMULATE` 同设不再丢 `--simulate`、icon.ico
> 各帧改为真实尺寸、大量死代码清理与输入热路径优化。

### 验证

- 外壳 `cargo test` 全绿；新增设备跟随判定（`should_rebuild`）与跨采样率重定时
  （`PcmBuffer::set_step`）单元测试。
- 真机回归：扬声器播放中插入耳机，平板声音即刻从耳机出；拔掉耳机回到扬声器；系统
  设置手动切换默认设备同样跟随；`shell.log` 可见「默认输出设备变化：A → B」，
  控制通道不受影响。

## [2.2.1] — 2026-11-20

### 修复

- **单实例唤醒不还原最小化**：托盘/快捷方式二次启动时 `window.show()` 不还原最小化
  状态，补 `unminimize()`（与托盘菜单动作一致）。
- **`PADLEND_SERVICE_CMD` 与 `PADLEND_SIMULATE` 同设时 `--simulate` 丢失**：模拟判断
  提升到 SERVICE_CMD 分支之前；SERVICE_CMD 解析支持双引号包裹的含空格路径。
- **icon.ico 声明 256×256 的帧内嵌的其实是 512×512 PNG**（与 128x128@2x.png 逐字节相同）：
  从 512 源重新导出，7 帧全部为真实尺寸。
- **文档过时内容批量修正**：README 默认值 / 热键全集 / 构建要求、PITFALLS 遮罩归属、
  TROUBLESHOOTING 排障指引、TAURI_MIGRATION 环境变量状态、bug_report 托盘菜单路径、
  vendor README 重打包指引，全部对齐 2.x 现状。

### 清理

- 删除从未接线的 `win/single_instance.rs`（1280 行）及其互斥体常量：单实例由 Tauri
  外壳负责，引擎里这组 API 全仓零调用。
- 删除 `pointer_speed` 写路径死簇：`SessionPort::set_pointer_speed` 与三处实现、
  路由 `restore_pointer_speed` 调用链——真实会话上 `set` 永远返回 `None`，该 fallback
  从未真正写过设备（teardown 恢复走的是会话自己的读写路径，不受影响）。
- 删除 `hotkeys` 里只写不读的 `stop` 标志与 `stopping()`；引擎 `service.stopped`
  死事件（前端无监听）；`KeyEvent` 第二份同形定义（keymap 直接复用
  `logic::events`，路由与引擎的手工字段转换一并删除）。
- 删除 `constants.rs` 与 `uhid.rs` 重复的 HID 常量副本（含已分叉的
  `KEYBOARD_KRO: u8`）、`raw_button_is_up` 及其常量（仅测试引用）。
- 删除 `tests/fixtures` 中 42 个零引用 JSON 夹具：config 用例数据早已内联进
  `config_cases.json` 索引、desktop 数据内联进测试；索引、对拍向量与路由场景基线保留。
- 前端删除死代码：`log:batch` / `fatal` 事件订阅、4 个零引用 RPC 常量与 mock case、
  `monitor` / `clipboard` 死图标、`parseLogLine`、tsconfig 的 `@/*` paths 与
  `@types/node`（tsc 验证无 Node 类型缺失）。

### 优化

- **Raw Input 每事件堆分配改 thread_local 缓冲复用**；无按键 flag 的纯位移事件完全
  跳过按键位图锁与位循环（位移事件占绝大多数）。
- `DesktopCanvas` 吸附高亮改为 key 缓存 + 拓扑变化时失效，不再每帧全量重写 DOM；
  `DevicesPage` busy 订阅拆分为扫描/连接两个按需订阅；`report_hz` 特判改数据驱动。
- `release.ps1`：无条件 `npm ci`、缺 cargo 显式告警并退出、免安装 zip 补 jar 校验和。

### 验证

- 引擎 `cargo test`：559 passed / 10 ignored / 0 failed（较 2.2.0 少的 13 个用例来自
  被删的 single_instance 模块测试）；新增 adb↔router 错误码一致性测试、methods 白名单
  测试补 `devices.cancel`。
- 外壳 `cargo test` 全绿；前端 `tsc --noEmit` 零错误、vitest 16 个文件 89 个测试通过。
## [2.2.0] — 2026-11-17

### 变更

- **默认对齐方式改为 1:1**：平板摆位的 `align` 默认值由 `proportional`（等比）改为
  `one_to_one`（1:1），新配置和自动摆位不再把 PC 边段归一化到平板边；已有配置里显式写的
  `align` 保持不变，显示器拓扑变化自动重锚定时也保留用户已选的对齐方式。

### 优化

- **输入热路径去掉锁内 Win32 调用与显示器克隆**：`Router::on_raw` 在拿 `Inner` 锁之前先取
  `GetCursorPos`，`track_pc_cursor` 只消费结果；显示器列表改为 `Arc` 快照缓存，桌面刷新时才
  重取，`monitor_for_handle` 不再每个事件 `monitors().to_vec()` 克隆含 String 的整套列表。
- **空闲心跳降频**：只有 `Captured` 状态才发空帧心跳，且最小间隔 4ms（最高 250Hz）；
  `IDLE` / `RETURNING` / `FAULT` 不再按 `report_hz`（1000Hz 时空闲也 1000 次/秒）写平板。
- **指标采样移出输入锁**：`tick_supervisor` 在 `Inner` 锁内只做检查，进程采样与 256 条延迟
  排序在锁外执行，避免每 2 秒阻塞一次输入线程。
- **adb 命令不再 5ms 忙等**：Windows 下用 `WaitForSingleObject` 阻塞等子进程退出，超时才
  `kill`；保留原有超时与返回码语义。
- **发送线程改条件变量等待**：`queue_cv` 在入队时唤醒、停止时 `notify_all`，删除 1ms 轮询；
  同一帧报文拼进复用缓冲后一次 `write_all`（最多 8 条），不再每帧 `new Vec<Vec<u8>>`
  并为每条报文各做一次系统调用。
- **接收缓冲改游标解析**：`receiver_loop` 用 offset 解析连续消息，循环结束统一 `drain` 一次，
  避免每条消息都把剩余字节前移的 O(n²) 行为。
- **Raw Input 诊断降噪**：首条事件必打，之后仅在 `PADLEND_ROUTER_DEBUG` 下每 5000 条采样；
  不再每 500 条无条件 `eprintln`（1000Hz 时 2 行/秒、8000Hz 时 16 行/秒）。

### 验证

- `cargo test`：572 passed / 13 ignored / 0 failed；新增显示器快照复用、指标锁外采样、
  Condvar 唤醒、分片接收、单次批量写等回归测试。
- 前端：16 个测试文件 90 passed，`tsc --noEmit` 无错误。
- 真机（华为 CGA-W00，`192.168.68.129:40639`）：全流程连接、UHID 鼠标/键盘、
  右推接管 → 左推交还、退出清理均通过；1000Hz 配置下空闲 `send_hz=0`、接管后约 215Hz。
## [2.1.0] — 2026-11-16

### 修复

- **崩溃 / 强制结束后的兜底链真正接线**：`exit.clean` 现在由引擎在启动时读取、正常退出时写入。
  上次不是正常退出（且非首次运行）时，启动会先 `cleanup_orphan_mask()` + `unclip_on_exit()`，
  会话建好后在后台 `force_cleanup()` 并恢复平板的 `pointer_speed` 与熄屏超时；退出时等会话
  teardown 最多 5 秒，清干净才写标记，否则让下次启动继续强制清理。此前这条链上的函数
  （`cleanup_orphan_mask`、`restore_pending_*`、`force_cleanup`、`unclip_on_exit`）全仓零调用，
  遮罩内的 atexit 兜底也只置了一个没人读的标志。
- **`--debug-raw` 退出挂死、键盘钩子卸载后 UAF**：Raw Input 线程改用 `WM_QUIT` 唤醒并做 2 秒
  有界 join（`WM_CLOSE` 是 hwnd=NULL 的线程消息，`GetMessageW` 不会返回 0）；键盘钩子的
  `HookContext` 改由钩子线程内的 `Arc` 持有，超时只 detach，不再提前释放上下文。
- **两条常驻线程 panic 即永久静默**：`sender_loop` / `supervisor_loop` 每轮用 `catch_unwind`
  包住，panic 限频记日志并退避，不再让「指针突然不动 / 不再自动重连」而无任何提示。
- **朝向识别的两处硬伤**：`find_orientation` 不再按字节切 UTF-8（`orientation=` 后首字符为
  多字节时会 panic）；交还控制权的唤醒标志只由朝向线程消费，不再被 adb 心跳 sleeping 抢走，
  2.0.6 承诺的「50ms 内补朝向」才成立。
- **布局「移除」真正落盘**：`layout.save` 新增 `remove:true` 分支，删除该设备该方向的存档、
  保存配置并按当前事实回退到另一方向或全局摆位；前端用返回值刷新预览。旧实现只清前端预览，
  重启后布局复活，保存按钮还会变灰。
- **配置项真正生效**：`report_hz` 在发送线程每轮重读；退出落点同时使用 `entry_margin_px` 与
  `boundary_inset_px`（此前落点用常量、`boundary_inset_px` 只存在于只被测试调用的死实现）。
- **配置校验合成一份**：`config::validate_tree` 统一 Rust 的两套校验（补上 `px_per_count`、
  `entry_margin_px` 与 9 个热键）；`gain=NaN` 恢复默认 1.0 并明确报「不是有效数值」，
  不再出现「issue 说已夹紧、validate 又拒绝」的矛盾。
- **`--no-hooks` / `--simulate` 不再安装 Raw Input**；ARMING 超时在 tick 里也会检查，
  推到边缘后停手不会永远卡在 `arming`。
- **RPC 与设备注册表**：每个 RPC 请求的并发上限改为 32，关停最多等在飞请求 1.5 秒；
  `registry.save_checked()` 把写盘失败交给事件日志，不再出现「界面显示已保存、重启回退」；
  自动重定位的「找不到平板」提示不会再因为计数越过阈值而永远不触发。
- **无线设备身份**：mDNS 发现合并 adb 服务（端口）与直接查询（TXT 里的硬件序列号），
  换 IP 后仍能按序列号找回；`adb connect` 必须以 `connected to` 判定成功，
  `cannot resolve host` 不再被当成连接成功。
- **向导第 0 步误判「未检测到设备」**：新版 platform-tools 的 `adb devices -l` 用空格
  而不是制表符分隔，旧解析只认 `\tdevice`，实测设备已连接也报未检测到。改为按空白
  切分、第二列等于 `device` 才计入，并补空格 / 制表符 / `unauthorized` 回归测试。
- **诊断包**：概要行也脱敏（此前会带原始序列号）；`README.txt` 如实写明 zip 只含
  `diagnostics.txt` 与 `README.txt`、不含日志和配置。
- **日志目录不再是空的**：`system.paths.logDir` 与前端「打开日志目录…」指向
  `%LOCALAPPDATA%\PadLend`（`service.log` / `shell.log` 的真实位置），托盘菜单同样直接打开它。
- **外壳启动失败可见**：sidecar 缺失时不再 `.expect` + `panic=abort` 静默消失，而是写
  `shell.log` 并弹「PadLend 无法启动」错误框；`updates.rs` 的 `eprintln!` 改走外壳日志。
- **发版**：`SHA256SUMS.txt` 写无 BOM UTF-8（2.0.6 的产物带 EF BB BF，首行校验会失败）；
  发布正文从 `CHANGELOG` 的对应版本小节生成，不再硬编码版本；CI 校验四处版本一致、
  检查校验文件无 BOM，并在缺产物时直接失败。
- **前端**：设备扫描成功会清掉旧的错误条；主题保存失败回滚 DOM 与 store；
  角落裁决与引擎统一为「方向明确（15%）优先、否则 priority」；IPv4/主机名严格校验；
  日志列表使用稳定序号 key；版本号统一从 `package.json` 读取。

### 清理

- 删除零接线的 `win/cursor_watch.rs`（850 行）与 `win/desktop.rs` 里只被测试调用的
  `entry_point` / `exit_position`（生产唯一实现是 `logic::geometry`）；删除遮罩内的假 atexit 壳。
- 删除 `tablet/cursor.rs`（360 行，与 `logic/router.rs` 的估计器重复）、
  `clockfmt::from_unix_utc`、`Engine` 的 5 个零调用访问器、`Registry::ids`、
  7 个未使用的 `EVENT_*`、不可达的 `Reply::Shutdown` 分支与死 fixture
  `tests/fixtures/rpc_golden/simulate.ndjson`；遮罩诊断不再输出 Python repr。
- 配置补丁不再把 `null` 变成字符串 `"None"`（字符串字段清空，布尔值用 `true`/`false`）；
  相关回归测试改名，不再以已删除的 Python 实现作为测试基准。
- `.gitignore` 补充 `__pycache__/`、`*.py[cod]`、`.pytest_cache/`、`.ruff_cache/`，
  并移除已跟踪的 pyc；`.mnemon/` 本地产物不再入库；删除与 `128x128@2x.png` 同字节的重复图标。
- 前端与外壳收尾：删除未使用的 `@tauri-apps/plugin-opener` JS 依赖、`serde` 直接依赖、
  `app_info` 命令、3 个未用的 window ACL、死 CSS 类与 token、`vite` 里已删的
  `service/` watch 以及 `segmentOffset` 的死参数；Tauri CSP 从 `null` 收紧为
  仅允许本地脚本/样式、IPC 与打包资源。
- 12 份过期迁移/可行性/验收文档移入 `docs/archive/`；README、TROUBLESHOOTING、DESIGN、
  TAURI_MIGRATION 的版本、依赖、日志与诊断说明改为当前实现。

### 验证

- 引擎 `cargo test`：562 passed / 13 ignored / 0 failed。清理阶段删除了死模块自带的
  13 个测试，因此计数从 575 回到 562；其余兜底、panic 护栏、朝向唤醒、UTF-8、布局删除、
  Raw Input、键盘钩子生命周期、adb devices 分隔符等回归用例仍全绿。
- 外壳 `cargo test`：1 passed / 1 ignored / 0 failed；`cargo check` 干净。
- 前端 `vitest run`：16 files / 90 tests passed；`tsc --noEmit` 干净；`vite build` 成功。
- 真机（Huawei CGA-W00，无线调试 `192.168.68.129:40639`）：`devices.scan` 识别为
  `hw:am4nbb5c23001691`；`devices.add` 自动 adb connect 并建链（3200×2136、landscape、
  xscale 1.312）；`wizard.check` 第 0/1 步通过（uhid 可打开）；退出后无 adb forward、
  无 scrcpy 进程残留；删除 `exit.clean` 后重启会记录「上次未正常退出」并重新写入标记。

> 本版已把 `package.json`、`package-lock.json`、`src-tauri/tauri.conf.json`、
> `src-tauri/Cargo.toml`、`padlend-core/Cargo.toml` 统一 bump 到 2.1.0；
> `release.yml` 会校验四处一致，缺一处会直接失败。

## [2.0.6] — 2026-11-15

### 修复

- **转屏识别时灵时不灵（真凶：adb 把 `sh -c` 的脚本拆开了）**：2.0.5 起朝向查询写成
  `device.shell(&["sh", "-c", "dumpsys input | grep -m1 'Viewport.*orientation='"])`。
  但 adb 客户端是把 `shell` 之后的 argv **用空格拼成一个字符串**再交给设备端 shell 的，
  于是设备上实际执行的是 `sh -c dumpsys`（不带参数、又慢又没有 Viewport 行），每轮 5s 超时。
  朝向检测此前一直靠「连续 3 次失败后退回完整 `dumpsys input`」的兜底在工作，所以
  用户看到的是「横屏转竖屏识别到了，竖屏转回横屏没识别」。现在直接执行 `dumpsys input`
  （单条命令，不经过 `sh -c`，实测 65–150ms），输出在本地解析。

- **接管期间在平板上转屏，界面不跟着变**：2.0.2 为了不让 dumpsys 拖慢指针，在接管期间
  **完全停掉**了朝向轮询 —— 用户拿着鼠标在平板上转屏（鼠标还停在平板那边）时，引擎一次都不查，
  界面就一直显示旧方向，直到把鼠标滑回电脑、下一轮查询才补上。现在接管期间也查，只是把周期
  放宽到 **60s**；交还控制权时 set_capturing(false) 会抬起 orientation_wake，让轮询线程 50ms 内
  醒过来立刻补一次，不用干等满周期。

### 验证

- 引擎 cargo test：lib 562 + rawinput 1 + tablet 5 全绿（新增 orientation_interval_backs_off_while_capturing）。
- 真机：连上后把平板从竖屏转横屏，20s 内界面跟着变；接管中再转回去，60s 内跟上；
  转屏后立刻交还（Ctrl+Alt+S），4s 内就看到新的方向与分辨率。

## [2.0.5] — 2026-11-15

### 修复

- **平板越用越卡、adbd 掉线（2.0.2 引入）**：朝向轮询每 2 秒跑一次
  `dumpsys window displays | grep -m1 mDisplayRotation`。输出看着只有几十字节，代价全在
  那份 window dump 上 —— 同一台 HONOR CGA-W00（Android 17 / 3200x2136）实测 **851ms 起步，
  忙时 4.7s / 7.7s / 13.4s**，而同样信息的 `dumpsys input` Viewport 行只要 **65–150ms**。
  引擎 5 秒超时只杀掉本地 adb 客户端，平板上的 dump 还在继续跑；2 秒后又发一条，
  几轮下来就是好几份 window dump 同时抢 WindowManager 锁（住在 system_server 里），
  平板越来越卡，直到 adbd 被拖死、无线调试端口跟着变。
  现在改成设备端 `dumpsys input | grep -m1 'Viewport.*orientation='`（只回一行），
  轮询周期 2s → 15s，失败翻倍退避（15 → 30 → 60s），连续 3 次拿不到才退回完整 dump。

- **无线调试换端口后只能重启应用**：平板上 adbd 一重启（无线调试自己掉一次线也算），端口就换一个；
  引擎的 mDNS 虽然找到了新地址并写回配置，但**会话是在连接时按旧 serial 建好的**，重连只会一直
  撞那个死地址，用户只能重启 PadLend。现在重定位成功后会 `set_requested_serial` 并把新地址交给
  `Router::connect_device` 重建会话，几秒内自动接上。


### 验证

- 引擎 `cargo test`：lib 562 + rawinput 1 + tablet 5 全绿（旧的 ROTATION_* 解析与两条用例已删，
  换成 Viewport 行的解析用例）。
- 真机对照（同一台平板、同一时刻）：`dumpsys window displays` 851ms / 1140ms / 8664ms，
  `dumpsys input` 64–150ms，`settings get` 59–92ms。
- 新版空闲时每 15 秒才有一次 adb 查询；`/proc/loadavg` 与 `/proc/pressure/io` 无跳变。

## [2.0.4] — 2026-11-15

### 修复

- **平板上用着用着指针卡一下（几秒级）**：路由线程每 10 秒同步跑一次
  `adb shell settings get system pointer_speed` 复查指针速度，失败时还会再补一条写命令。
  平板 system_server 一忙（这台 HONOR 平板 load 14+，`settings get` 偶尔要 17 秒），
  两条 adb 调用各自卡满 5 秒超时 —— 那十几秒里路由线程不 drain 发送队列，平板上的指针
  直接冻住，松手后再跳一段。真机实测：注入 600 次移动，平板 `/dev/input/event12`
  收到 **0** 个事件。
  现在 adb 心跳与 pointer_speed 复查都挪到独立后台线程（每 2 秒一条 `echo` 探活、
  每 10 秒复查一次），路由线程只读缓存结果，任何情况下都不再阻塞在 adb 上；复查失败时
  也不再补那条会再堵 5 秒的写命令。
- **链路探针跟着改成读缓存**（2.0.3 加的）：故障判定逻辑不变 —— 连续 3 次、约 30 秒
  判定掉线并交还键盘鼠标，只是不再由路由线程承担这次 adb 往返。

### 验证

- 引擎 `cargo test`：**568 passed / 13 ignored**。
- 真机：修复后同样注入 400 次移动，平板侧 `/dev/input/event12` 收到 387 个报文
  （修复前 0 个），路由日志里不再出现成对的 5s 超时。
## [2.0.3] — 2026-11-15

### 修复

- **平板掉线后界面一直「已连接」，键鼠全被吞掉**：控制通道是 adb forward 出来的**本地** socket，
  平板的无线调试断掉（重开无线调试、平板断网或重启）时这条本地连接不会报错 —— 对端是 adb server，
  它照样 ACK。于是 `health()` 一直是 healthy、状态停在 CAPTURED，低级键盘钩子继续吞键：看着像
  「键盘又失效了」，其实鼠标也一样没反应，而且界面还显示已连接。
  现在每 10 秒的 pointer_speed 复查前先跑一条最小 adb 命令（`echo link-probe`）当心跳，
  连续 3 次（约 30 秒）失败就 FAULT：交还键盘鼠标、补发全松、界面如实显示故障，随后 supervisor
  按退避自动重连。
- **无线调试换端口后自动重连只会撞旧地址**：自动重定位（用 mDNS 找同一 IP 的新端口）此前要求
  「facts 为空」才触发，而掉线时 facts 一直留着 —— 永远不触发。现在 FAULT 状态也算断线，
  重定位会在 1–2 秒内查到新端口、改写 config 里的地址，随后的自动重连直接连上新端口。

### 验证

- 引擎 `cargo test`：**568 passed / 13 ignored**（新增 `adb_link_death_faults_even_when_socket_looks_fine`：
  会话自检健康、只有 adb 探针连续失败 3 次时才降级，链路恢复后自动重连回 IDLE）。
- 真机：连接状态下 `adb disconnect` 掉平板 → 约 30 秒后界面转故障、键盘立刻交还 → 自动重定位与
  重连在数秒内把连接恢复（详见 docs/PITFALLS.md 第 25 节）。

## [2.0.2] — 2026-11-15

### 修复

- **指针比例报错说不清哪儿不对**：填/校准出 1 以下的数时，保存只弹一句「motion.px_per_count 必须是
  0 或 1..10」，既不带当前值也不说从哪来。现在数字框在输入时就把 (0,1) 夹到 1、超过 10 夹到 10，
  校准结果的「使用这个结果」同样夹到 1–10，校验失败时的文案会带上当前值。
- **平板上的鼠标一顿一顿**：引擎原来每 1 秒在平板上跑一次**完整**的 `dumpsys input` 来查朝向。
  它要拿 InputReader 的锁、把整份 dump（本机 69 KB）通过 adb 传回来，而且 dumpsys 本身要占用
  system_server 的主线程 —— 输入派发就卡在那里。实测这时平板侧收到的报文每 ~1 秒卡 100ms 左右、
  随后成串追赶，正是「卡一下然后一下跳到右边」的观感。现在：
  - 查询降到每 2 秒一次，且只问窗口管理器的显示旋转（`dumpsys window displays` 里 grep
    `mDisplayRotation=`，传输几十字节）；廉价查询连续失败 3 次才退回旧的 `dumpsys input`。
  - **接管期间完全不查**：Router 一旦进入 CAPTURED 就通知会话停掉后台轮询，交还后才恢复 ——
    平滑度只在真正移动鼠标的时候才重要，朝向变化在交还后的第一轮就会补上。
- **卡顿后的追赶太猛**：1.7.10 起一帧最多发 4 条报文，卡顿积压时仍会 4 条连发，Android 的指针加速
  把这串连发当成更快的手势，落点一跳十几像素。现在普通移动报文稳态 1 条/帧、队列真有积压才 2 条/帧
  （入口 warp/pin 的 burst 不受影响，仍按 4 条/帧）。

### 验证

- 平板侧客观测量（HONOR CGA-W00 3200×2136，getevent 采样 /dev/input 鼠标节点，PC 侧用 10ms 精确注入
  400 次 ±2/±1 位移）：修复前平板收到报文的到达间隔 p50 ≈ 8.6–9.8ms、p90 ≈ 15–17ms、p99 ≈ 27–31ms、
  最坏 100–125ms，每 4 秒窗口内有 1 次 >50ms 的停顿；音频转发开关与这个抖动无关（关掉照样有尖峰）。
- 引擎 `cargo test`：**567 passed / 13 ignored**（新增朝向解析 2 条、burst 出帧 1 条）。
- 前端 `npx vitest run`：**78 passed / 16 files**；`npx tsc --noEmit` 干净。
## [2.0.1] — 2026-11-15

### 新增

- **指针比例可以直接填**：`motion.px_per_count` 从「只能由校准写入」变成设置页里的数字框（标「即时生效」），
  取值 0（按分辨率推理论值）或 1–10。校准对话框仍然负责测值并填入，用户可随手再微调。

### 修复

- **校准值随手速浮动**：Android 指针加速让同样位移在不同手速下得到不同比例（本机快推 2.4–2.6、
  慢推 2.9–3.5，跨度约 1.4 倍），「校准一次就准」并不成立。默认值改为 **2.0**（实测中位偏下）：
  估计器宁可「到顶」判晚，也不在屏幕中间交还；校准值只当上限，建议再往下调 10–20%。
- **设置页控件被撑满**：滑条数值框被 `.input` 的 `width:100%` 拉满整个控件列（速度一行里框比滑条还长），
  下拉框同样；现在数值框固定 64px、下拉框按内容宽（≤190px）。
- **杂项卡片只用了半张**：字段行是「固定标签列 + 剩余宽度」，开关落在第二列开头就停在卡片中间，
  右半个卡片全空、说明文字挤成窄条；改成「标签吃掉剩余宽度 + 控件贴右」后开关回到最右边。
- **「有未保存的修改」徽章不复位**：徽章只在改动时置位、保存后才清除，于是把值改回原样仍然提示未保存；
  现在每次都按「草稿 vs 已保存配置」重新算，改回原样徽章自己消失（新增用例覆盖）。
- **CI 的 `npm ci` 失败**（run 43699945174）：`package-lock.json` 里 `@jridgewell/sourcemap-codec`
  还停在 1.4.0，而依赖树要求 1.6.0，`npm ci` 直接 EUSAGE 退出（前端 job 的 Install 步骤失败，
  后面三步全 skipped）。重新 `npm install` 同步锁文件后 `npm ci --dry-run` 通过。

### 变更

- 默认值调整：上报频率 1000 → **125 Hz**、穿回阈值 80 → **120 px**、保持平板亮屏改为**默认关闭**
  （连接期间要改平板熄屏时间，默认不动它）、转发平板声音保持默认关闭。已有 `config.yaml` 不受影响。

### 验证

- 引擎 `cargo test`：**558 passed / 13 ignored**（fixtures 的默认值、修复用例同步更新）。
- 前端 `npx vitest run`：**76 passed / 16 files**；`npx tsc --noEmit` 干净；`npm ci --dry-run` exit 0。
- 设置页真机确认：数值框变小、杂项开关贴右、指针比例可输入。
## [2.0.0] — 2026-11-15

### 新增

- **指针校准**：设置 → 鼠标 → 「指针校准…」。引擎把平板指针钉到左上角，用户一路推到屏幕最底部，
  用「平板高 ÷ 累计 HID 计数」反推 1 个计数对应多少像素，写入 `motion.px_per_count` 并**即时生效**
  （估计器只换比例、不重置位置）。不校准时退回 xscale 理论值。
  本机实测真实比例约 2.4–2.9 px/计数，而 xscale 只有 1.312 —— 这也是「指针还在屏幕中部就交还 PC」
  的第二层原因（第一层是丢包，1.7.10 已修）。
- 设置页的滑条数值变成**可输入的文本框**（速度 `0.84×`、边界 `10 px` 等）：输入回车/失焦提交，
  自动夹到上下限并按步长取整，Esc 还原；输入框与滑条双向同步。

### 修复

- **接管之后全局快捷键全部失效（连「交还 / 急停」也是）**：接管时低级键盘钩子把 Ctrl/Alt 的按下
  一并吞掉，Windows 的修饰键状态不更新，`RegisterHotKey` 永远不会派发 `WM_HOTKEY` —— 用户按
  `Ctrl+Alt+S` 交还、`Ctrl+Alt+Q` 急停、以及平板后退/主页/音量这些键**全部没有反应**（1.x 起就存在）。
  现在 CAPTURED 期间由钩子自己比对组合键（`CaptureHotkey` + `on_key_action`），命中即吞掉并在锁外
  执行动作，不再依赖 `WM_HOTKEY`。
- **指针校准只接受正计数**：推到底边后继续往上推会让计数变负（本机 −84），旧公式算出
  `2136/84 = 25.43 px/计数` 这种离谱比例；现在返回 0，界面提示重新校准。
- **键盘修饰键「按下了却抬不起来」**：Ctrl+Alt+S 接管时，Ctrl/Alt 的按下发生在 IDLE 被放行，
  抬起发生在 CAPTURED 被吞掉，Windows 认为它们一直按着 —— 左 Alt 卡住后所有字母都变成菜单快捷键，
  表现为「键盘大面积失灵/对不上」。现在按 vk 记住「按下是否放行」，抬起跟随同一个决定
  （`Inner::passed_keys`），被吞下的键依旧成对吞。

### 变更

- 侧栏去掉「工作区」这行标题，导航直接从第一项开始。
- 「保持平板唤醒」的说明删掉两段容易误导的补充（「引擎在连接时设置这一项…」「不会修改开发者选项…」），
  只保留实际行为说明；该项本来就有「重连后生效」徽章。

### 验证

- 引擎 `cargo test`：**557 passed / 13 ignored**（新增 `key_release_follows_down_decision`、
  `calibration_ratio_uses_height_over_counts`、`calibration_pins_and_ends_on_return`、
  `capture_hotkey_fires_while_captured`、`calibration_rejects_non_positive_counts`）。
- 前端：`npx vitest run` 75 passed / 16 files（新增 `sliderField`、`pointerCalibration` 两组），`tsc --noEmit` 干净。
- 依赖：`motion.px_per_count` 缺省 0（未校准），旧配置文件无需迁移。

## [1.7.10] — 2026-11-15

### 修复

- **指针还在屏幕中部就交还 PC**：接管时引擎会先把平板指针钉到入口边，这一步是一批
  `warp + pin` 位移报文（20 条以上）。原来 burst 报文会挤在同一帧里一次写完，超过 Linux
  evdev 每设备 **8 个 packet 的环形缓冲**，内核丢掉最旧的报文（`SYN_DROPPED`），平板指针只走了
  一小段；估计器却按已经发出的条数记账，于是模型比真实指针超前几百像素 —— 往上推时模型先到
  `y=0` 触发交还，真实指针还在屏幕中上部。丢几条取决于时序，所以表现成「有时候」。
- 现在每帧最多发 4 条报文，`burst` 同样限流（`constants::PACKETS_PER_FRAME`），入口对齐的
  22 条分 6 帧发出（`n=4/4/4/4/4/3`），总位移不变。

### 验证

- 引擎 `cargo test`：**552 passed / 13 ignored**（`drain_sends_at_most_four_packets_per_frame`
  覆盖 4/4/2 的发送节奏）。
- 真机（HONOR CGA-W00）：修复前「下移 500px → 交还 → 重新接管」4 轮里 2 轮指针停在屏幕
  73% / 88% 高度；修复后 4 轮全部回到顶部（`orange=0`）。

## [1.7.9] — 2026-11-15

### 调整

- 设置页的快捷键字段不再重复解释「设成 Ctrl+Ctrl 就是连按两下 Ctrl」，也不再在字段下方补一句
  「快速连按两次 Ctrl 触发」：是不是双击由用户自己决定，字段只显示当前值。功能说明仍保留在
  「快捷键」这一组的描述里。

### 验证

- `vitest` 71 passed / 14 files；`tsc --noEmit` 通过。真机：设置页快捷键组只剩当前值与「点击修改」。

## [1.7.8] — 2026-11-15

### 新增

- **双击修饰键**：快捷键除了「Ctrl+Alt+S」这种组合键，还可以设成**快速连按两次同一个修饰键**，
  例如 `Ctrl+Ctrl`（连按两下 Ctrl）。设置页的录制控件连按两下就写回，字段下方会提示「快速连按两次 Ctrl 触发」。
  为什么不是普通热键：Windows 的 `RegisterHotKey` 只接受「修饰键 + 主键」，裸修饰键不会派发
  `WM_HOTKEY`，所以双击走的是键盘钩子的按键序列识别（400ms 时间窗，左右 Ctrl 都算）。
  中间按过任何其他键（例如 Ctrl+C 里的 C）就作废，不会在打字时误触发。

### 调整

- 关于页的「检查更新」「Release 页面…」两个按钮从页头移到「版本与更新」卡片里，与版本信息放在一起；
  删除仓库卡片里关于发版节奏的说明文字。

### 验证

- 引擎 `cargo test`：**552 passed / 13 ignored**（新增双击识别的解析、时间窗、跨修饰键、Ctrl+C 作废等 8 条用例）。
- 前端 `vitest`：**71 passed / 14 files**（新增双击文本校验、录制控件连按两下写回）；`tsc --noEmit` 通过。
- 真机（HONOR CGA-W00）：把「接管 / 交还」录成 `Ctrl+Ctrl` 并保存后，连按两下 Ctrl 切换接管状态，
  单按一次 Ctrl、Ctrl+C 都不会误触发。

## [1.7.7] — 2026-11-15

### 新增

- **关于页**：版本、检查更新、仓库地址（`https://github.com/measureer/PadLend`）、构建与许可信息集中到
  一个常驻页面。托盘与溢出菜单的「关于 PadLend…」改成切到该页；旧的「关于」对话框删除。页内「检查更新」
  就地显示结果（已是最新 / 发现新版本 + 发布说明 + 下载按钮），不用再叠一层对话框。
- **平板快捷键**：新增后退 / 返回主页 / 最近任务 / 通知栏 / 电源键 / 音量 + / 音量 - 七组全局热键，
  默认为 `Ctrl+Alt+B / H / R / N / P / PageUp / PageDown`，都能在设置页改。前五类走 scrcpy 的
  `INJECT_KEYCODE`（DOWN + UP 两条），通知栏走 `EXPAND_NOTIFICATION_PANEL`，不接管也能操作平板。

### 修复

- **快捷键「能改文本但不生效」**（用户报告）。三个原因叠加：
  1) 前端 `useHotkeys()` 把 `Ctrl+Alt+S/Q` 写死在 JS 里，只监听窗口 keydown，收进托盘就失效；
  2) 引擎虽然用 `RegisterHotKey`，但绑定表也写死这两个组合键，配置文本从来没人解析；
  3) 窗口在前台时 JS 与引擎**同时**处理，切换两次等于没切换。
  现在全局热键只由引擎注册（`HotkeyAction` 表由配置生成），前端只保留 `Ctrl+,` 这类界面内快捷键；
  设置页改用**录制控件**（点一下按组合键），写出的文本与引擎 `parse_combo` 同一套规则，
  保存后引擎先卸旧绑定再重装，立即生效。只按 Shift 的组合、小键盘乘号这类引擎不认的键会被拒绝并提示。
  被别的程序占用的组合键（本机 Ctrl+Alt+N / Ctrl+Alt+P 已被占用）以前只打一行 stderr，
  界面看不到；现在会额外记一条「快捷键未注册：…可能已被其他程序占用」的日志，用户能知道该换一个。
- **改设置要重启才生效**：`Router` 持有的是构造期 `Config` 快照，保存配置只同步了音频/熄屏/端口/
  指针速度。现在 `Router.cfg` 变成 `RwLock<Config>`，`config.save` 调 `Engine::apply_live_config()`
  原地替换并重装热键；鼠标倍率、上报频率、键盘拦截、剪贴板同步、快捷键等改完即生效。
- **设置项的「生效方式」写在界面上**：按引擎真实行为给字段挂徽章 —— 「转发平板声音」「保持平板亮屏」
  标「重连后生效」（引擎在连接时读取），「打开软件自动连接上次连接的设备」标「重启后生效」
  （只在启动时读），其余为即时生效。提示文案同步改成「改完要断开再连一次」而不是含糊的「重新连接」。

### 验证

- 引擎 `cargo test`：**544 passed / 13 ignored**（新增 hotkeys 解析/分发/生命周期用例、
  AndroidAction 映射用例；`config_cases.json` 补齐 9 个快捷键键与默认值）。
- 前端 `vitest`：**69 passed / 14 files**（新增 `hotkeys.test.ts` 4 条、`hotkeyRecorder.test.tsx` 3 条、
  `aboutPage.test.tsx` 2 条）；`tsc --noEmit` 通过。
- 真机（HONOR CGA-W00，Android 17）：改快捷键保存后旧组合键立刻失效、新组合键生效；
  `Ctrl+Alt+B/H/R/N/P` 能分别触发后退 / 主页 / 最近任务 / 通知栏 / 电源，音量键同理；
  关于页显示版本与仓库地址，「检查更新」返回「已是最新版本」。

## [1.7.6] — 2026-11-15

### 修复

- **平板转成竖屏后，布局页的平板还是横的**。设备页/标题栏显示「竖屏」，但「桌面布局」画布里的矩形
  一直是连接时那套 3200×2136。原因是 `DesktopCanvas` 里的尺寸只存在一个 `tabletSizeRef`，默认值写死
  3200×2136，只有**双击平板**才会互换一次，引擎通过 `facts` 报来的真实尺寸从来没被用上。现在旋转时
  按 `facts.width/height` 同步尺寸并重算视野；画布上的标签也改成跟着「实际画出来的尺寸」走，双击预览
  横竖不会再出现标签与形状对不上。
- 旋转事件（`orientation`）此前只写日志、不更新设备事实，`facts` 轮询到来之前标题栏会短暂维持旧方向；
  现在旋转事件一并写进 store。

### 新增

- **检查更新**：从 GitHub Releases（`measureer/PadLend`）读取最新发布，与本机版本比较。入口在「关于 PadLend」
  对话框的「检查更新…」按钮与右上角溢出菜单。发现新版本时列出发布说明、安装包文件名与大小，可一键用
  系统浏览器打开下载地址或 Release 页面；已是最新时直接说明。请求走 WebView2（跟随系统代理）。
  版本判断走 `/releases/latest` 的网页重定向（不消耗 API 配额，重定向后的 URL 就是 tag），发布说明与
  资产列表再尽量用 REST API 补充；实测共享出口 IP 上 api.github.com 很容易 403 限流，只用 API 会经常查不了。
  失败时显示 404 / 限流 / 网络错误的中文原因，不会自动下载或安装。

### 验证

- 前端 `vitest` **53 passed / 10 files**（新增 `src/tests/updates.test.ts` 8 条：版本比较、安装包挑选、
  GitHub 响应解析、404/限流/网络异常），`tsc --noEmit` 通过。
- 真机：平板用 adb 切到竖屏，布局页矩形随之变竖并自动重算视野；点「检查更新」显示「已是最新版本」
  （GitHub 上当前仍是 v1.4.0，本机 1.7.6）。

## [1.7.5] — 2026-11-15

### 修复

- **托盘菜单「打开配置…」「打开日志目录…」完全无效**（提示「无法打开：undefined」）。前端走的是
  插件的 `plugin:opener|open_path` 命令，它要先过 capability 里的 path scope；而能力清单只写了
  `opener:allow-open-path`（Tauri ACL 里明确是 “without any pre-configured scope”），空 scope
  等于拒绝一切路径。修法：外壳新增自己的 `open_path` 命令，直接调插件的 Rust API，绕开这层
  scope；前端顺便把 Rust 的裸字符串错误包成 `Error`，不再冒出 undefined。
- **绕开 scope 后「打开配置…」仍然打不开**：Windows 默认不给 `.yaml` 登记文件关联（`assoc .yaml`
  查不到），而且 ShellExecute 对这种情况**不报错却什么都不启动**（`Start-Process config.yaml`
  无异常、无窗口），所以"关联失败再兜底"这条路是死的。现在 `open_path` 对文本类扩展名
  （yaml/yml/json/log/txt/ini/md/conf/csv）直接用 `notepad.exe` 打开，目录与其他文件仍交给系统关联。
- **窗口收在托盘时，托盘的「关于」「运行诊断」「首次设置向导」点了像没反应**。这三个开的是应用内
  对话框，窗口隐藏时对话框确实渲染了，但没人看得见。现在点击前先 `show` / `unminimize` /
  `set_focus` 主窗口。
- 「关于」里的组件说明还是 1.7.0 之前的：写着「业务引擎仍由 Python 服务进程承载」和 PyYAML / psutil。
  改成 Rust 引擎 padlend-core，第三方按 THIRD_PARTY_NOTICES 的实际清单重写。
- 诊断对话框状态栏会把引擎脱敏后的 `<serial>` 当设备名显示；现在优先用设备事实里的真序列号，
  读不到就显示「序列号已脱敏」。

### 验证

- 前端 `vitest` **45 passed / 9 files**、`tsc --noEmit` 通过；`cargo check`（src-tauri）通过。
- 真机：托盘「打开配置…」用记事本打开 config.yaml；「打开日志目录…」打开资源管理器；
  窗口收进托盘后点「关于」，窗口自动弹出并显示对话框。

## [1.7.4] — 2026-11-15

### 新增

- **设置 → 杂项 → 「打开软件自动连接上次连接的设备」**。以前 `device.auto_connect` 只能在
  首次运行向导里设置，装好之后再想开 / 关就没有入口了。现在它作为开关出现在杂项首项，
  写的是 `device.auto_connect`（地址沿用配置里保存的上次设备）；关掉后启动会停在设备页，
  等用户手动点「连接此设备」。这项在启动时读取，所以保存后下次启动生效。

### 验证

- 前端 `vitest`：**45 passed / 9 files**（新增两条用例：杂项首项是 `device.auto_connect`、
  写回不丢同段的 serial / known）；`tsc --noEmit` 通过。
- 引擎 `cargo test`：**541 passed / 13 ignored**（本次未改引擎代码）。
- 真机：关掉开关 → 重启应用不再自动连接；打开开关 → 重启后直接连上 HONOR CGA-W00。

## [1.7.3] — 2026-11-15

### 修复

- **打开应用后自动连上了平板，界面却一直显示「未连接」**。设备事实的镜像开关
  （Engine::facts_ready）只在 devices.connect 里打开，而 auto_connect 的首次连接是
  Router::start() 里的 supervisor 线程自己做的，根本不经过那个 RPC。于是 supervisor
  连上之后 poll_facts_once() 一直提前返回，app.bootstrap 的 facts 恒为 null、
  facts 事件也永远不推——设备页、标题栏、托盘全显示未连接，可平板其实已经能被控制。
  现在引擎启动时若 auto_connect 已开就一并打开事实镜像；devices.connect 里的那次
  保留不变（手动连接 / 关掉自动连接后手动连仍然生效）。

### 变更

- **设置页改版**：原来的「手感」分组改名为「鼠标」，并与「键盘」「快捷键」一起放在
  左列；「杂项」单独放右列。窄窗口（< 1180px）下两列自动叠回单列。

### 验证

- cargo test --manifest-path padlend-core/Cargo.toml：**541 passed / 13 ignored**。
- 前端 vitest：**44 passed / 9 files**（设置页用例改为断言「鼠标」与两列分组）；
  tsc --noEmit 通过。
- 独立引擎 + auto_connect=true 实测：不调用 devices.connect，8 秒后 app.bootstrap
  返回 connected=true、facts.serial=192.168.68.129:35071（3200×2136），事件流里也能
  看到 facts 推送。

## [1.7.2] — 2026-11-15

### 修复

- **开启「转发平板声音」后平板静音了、电脑却一点声音都没有**。`AudioServer` 的监听
  套接字为了能定时检查停止标志设成了非阻塞，而 Windows 上 `accept()` 出来的连接会**继承**
  这个标志；播放线程第一次 `read` 立刻拿到 `WSAEWOULDBLOCK(10035)` 就退出，引擎侧只看到
  「播放器把连接关了」。也就是说 1.4.0 起这条音频链路**一次都没真正播出去过**，只是被
  「平板侧已静音」掩盖了。现在连接建立后先 `set_nonblocking(false)`，读循环再补一层
  `WouldBlock` 兜底。
- **上一条修完，声音通了但全是爆音/杂音**。scrcpy 5.0.1 服务端的音频**默认 codec 是
  opus**，命令行里的 `raw_stream=true` 是视频侧的旧开关、5.0.1 已忽略，于是音频 socket
  上传的是一整条 Ogg Opus 流（实测首字节 `4F 70 75 73 48 65 61 64` = `OpusHead`），
  播放器把它当 48 kHz/2ch/16bit 裸 PCM 播，出来就是连续爆音。现在开音频时命令行补
  `audio_codec=raw`，服务端改走 AudioRecord 裸流分支；同样 12 秒采集从 156 KB 变成 1.9 MB，
  与 48000×2ch×16bit 的理论量一致。
- **点「断开连接」或退出程序不会断开与平板的无线调试**。`adb connect host:port` 建起的
  链路不在会话 teardown 的清理范围里（那里只 pkill 服务端、`adb forward --remove`），
  平板会一直留在 `adb devices` 里。新增 `tablet::adb_links` 登记「PadLend 自己建立的
  无线连接」，`devices.disconnect` 与 `Engine::shutdown()` 时逐条 `adb disconnect`；
  用户自己在终端 `adb connect` 的链路不登记，不会被顺手掐掉。

### 新增

- **外壳日志 `%LOCALAPPDATA%\PadLend\shell.log`**：Tauri 外壳是窗口子系统进程，没有
  控制台，`eprintln!` 写出去没人看得到——上面那条音频问题因此在日志里只留了一半
  （引擎说「播放器把连接关了」，播放器为什么退出却查不到）。现在外壳启动、音频接收器
  端口、输出设备与采样格式、播放失败原因、panic 位置都落盘；超过 1 MiB 轮转成
  `shell.log.1`，与引擎的 `service.log` 同目录，用户回传一份即可。
- 音频输出补齐 `I8/I32/I64/U8/U32/U64/F64` 采样格式（原来只认 `F32/I16/U16`，遇到
  只报 `I32` 的声卡会直接失败）。

### 验证

- `cargo test --manifest-path padlend-core/Cargo.toml`：**541 passed / 13 ignored**
  （新增 `tablet::adb_links` 的两条用例）。
- 前端 `vitest`：**44 passed / 9 files**；`tsc --noEmit` + `vite build` 通过。
- 真机 HONOR CGA-W00（Android 17）：开音频连接后 `shell.log` 依次出现
  「收到头部：48000 Hz / 2 ch / 16 bit → 输出设备：扬声器 (Realtek(R) Audio) / F32 /
  2 ch / 48000 Hz → 播放已开始」，引擎侧不再出现「播放器写入失败」；旁路抓音频 socket
  字节确认已是裸 PCM（12 秒 1.9 MB，首字节不再有 `OpusHead`）。
- 断开连接与退出程序后 `adb devices` 不再列出该无线端点。

## [1.7.1] — 2026-11-15

### 修复

- **开启「转发平板声音」后一直卡在「连接中」，约 30 秒报连接超时**。两个 bug 叠加所致：
  1. scrcpy 5.0.1 的 dummy 字节只发给**第一条** accept 的 socket，而 `connect_socket()`
     让音频、控制两条通道都去读 dummy，控制通道必然白等 `handshake_retry_timeout`（8 秒）
     后被误判成「音频通道不可用」。现在 `handshake_socket` / `try_handshake` 接收
     `expect_dummy`，只有该通道确实是第一条连接时才读：audio=true 时音频读、控制不读，
     audio=false 时单通道仍读。
  2. `restart_without_audio()` 重启服务端前没有重推 jar。服务端带 `cleanup=true`，被杀时会把
     `/data/local/tmp/scrcpy-server-manual.jar` 删掉，新服务端 ClassNotFound 秒退，之后每次
     握手都被立即关闭，一路耗到 `CONNECT_TIMEOUT_S=30`。现在 `spawn()` 前先
     `push_if_needed()`（用 `adb md5` 判断远端 jar 还在不在）。
  合起来的效果是：音频这条可选通道失败不会再拖死整次连接，真机开音频 2 秒级连上。

### 验证

- `cargo test --manifest-path padlend-core/Cargo.toml`：**539 passed / 13 ignored**
  （新增 `audio_mode_does_not_wait_for_dummy_on_control_channel`；回退用例补了
  「重启前必须重新推送 jar」的断言）。
- 前端 `vitest`：**44 passed / 9 files**；`tsc --noEmit` + `vite build` 通过。
- 真机 HONOR CGA-W00（Android 17）开启「转发平板声音」：日志顺序为
  「音频通道已建立 → 控制通道已建立 → UHID 已创建」，`tablet.connect` 2.2 秒返回 3200×2136。

## [1.7.0] — 2026-11-15

### 变更

- **Python 业务服务整体移除，仓库只剩 Rust**：`core/`、`win/`、`tablet/`、`service/`、
  `padlend/`、`main.py`、`config.py`、`constants.py`、`pyproject.toml`、
  `requirements*.txt` 与 `tests/` 全部删除，业务逻辑只由 `padlend-core` 承担。
  安装包不再捆绑 14 MB 的 `padlend-service.exe`，也不再包含 CPython 运行时与
  PyInstaller bootloader；`LICENSES/` 里对应的四份许可证一并移除。
- **构建工具链改为 PowerShell**：新增 `tools/build-core.ps1`（编译引擎、按 Tauri 要求的
  `padlend-core-<triple>.exe` 命名放进 `src-tauri/binaries`，并同步刷新
  `src-tauri/target/{release,debug}` 里会被手工运行复用的副本）与 `tools/release.ps1`
  （前端 → 引擎 → 测试 → `tauri build` → 免安装 zip → SHA256）。原先的
  `tools/*.py`（release / build_sidecar / build_core / probe / acceptance / 图标与
  jar 重打包）随 Python 一起删除。
- **引擎发现逻辑收口**：`src-tauri/src/bridge.rs` 的 `resolve_service()` 只找
  `padlend-core*.exe`，删掉 `PADLEND_ENGINE=python` 与 `python -m service.server`
  回退分支；外壳不再给子进程注入 `PYTHONUNBUFFERED` / `PYTHONIOENCODING`。
  `PADLEND_SERVICE_CMD` / `PADLEND_SIMULATE` 保留。
- **对拍 fixture 随源码搬家**：`tests/fixtures/` 迁到 `padlend-core/tests/fixtures/`，
  `tablet_vectors.rs`、`rawinput_vectors.rs`、`logic/router.rs` 三处路径引用改到
  `CARGO_MANIFEST_DIR`，`cargo test` 不再依赖仓库根的 Python 目录；向量测试名从
  `*_match_python` 改为 `*_match_baseline`。
- **CI / Release 工作流**：删除 `setup-python` 与 pip 步骤，新增独立的 Rust 引擎测试
  job；desktop job 用 `tools/build-core.ps1` 产出 externalBin；Release 直接调用
  `tools/release.ps1`。
- 版本号 1.7.0：`package.json`、`package-lock.json`、`src-tauri/tauri.conf.json`、
  `src-tauri/Cargo.toml`、`padlend-core/Cargo.toml`。

### 修复

- **校验和不再混入历史产物**：旧 `release.py` 的 `make_sha256()` 会把 `dist/` 里所有
  文件都算进去，包括 1.1.x 遗留的安装包。`tools/release.ps1` 打包前先清掉
  `dist/PadLend-*`，只对本轮产物生成 `SHA256SUMS.txt`。
- **版本号只有一个来源**：发版脚本统一读 `src-tauri/tauri.conf.json`；Release 工作流的
  tag 校验也从 `padlend.__version__` 改成该字段——1.6.0 时 `padlend/__init__.py` 还写着
  1.4.0，旧校验会让 `v1.6.0` 的 tag 构建直接失败。

### 验证

- `cargo test --manifest-path padlend-core/Cargo.toml`：**538 passed / 13 ignored**
  （532 单测 + 6 个 fixture 回放）。
- 前端 `vitest`：**44 passed / 9 files**；`npm run build`（`tsc --noEmit` + vite）通过。
- `npx tauri build` 产出 `PadLend_1.7.0_x64-setup.exe`；引擎 `--simulate` 的
  `system.paths` 返回 `version: 1.7.0`，`ready` 事件同步。

## [1.6.0] — 2026-11-14

### 修复

- **连接期间整个界面不再卡死**：引擎的 RPC 循环（`padlend-core/src/rpc.rs`）过去在
  stdin 线程里同步执行每个请求，`devices.connect` 这种要等设备出现的请求会把后面所有请求
  （保存设置、移除设备、急停）都堵在队列里——表现就是「点了连接之后整页点什么都没反应，
  去设置里关掉声音转发也不生效」。1.6.0 改为**每个请求一个线程**，慢请求打
  `[rpc] devices.connect 耗时 12000ms（期间其它请求不受影响）`，界面其它按钮随时可用。
- **连接可以取消**：设备页在连接中把「连接此设备」换成「取消连接」（新 RPC
  `devices.cancel`）。取消后服务端立刻返回，会话在选设备、推 jar、握手、建 UHID 的每一步之间
  检查取消标记，不会再出现「点了连接就锁死十几秒」。取消也可能发生在 `adb connect` 那 6 秒里，
  这时会在真正拉起会话之前就收尾，不会出现「点了取消、后台又自己连上」。连接总超时从 45 秒收到
  30 秒，并且每 8 秒在日志里报告一次进度（`仍在连接 <serial>（可点「取消连接」中止）`）。
- **开启「转发平板声音」不再导致连不上**：Android 11（API 30）以下没有系统音频回采，
  `audio=true` 时 scrcpy 服务端起不来，过去会白等 8 秒握手再回退。现在连接前先查
  `ro.build.version.sdk`，低于 30 直接只开控制通道并记一条
  `系统 Android API 29 不支持音频回采（需要 11/API 30），本次只开控制通道`；
  同时音频握手失败仍保留原来的「回退为仅控制通道」路径。
- **同一台平板换端口不再变成两台**：无线调试每开一次端口都会变，扫描会先为「客户端未知的新端口」
  建一条临时记录，随后按硬件序列号改名时又因为端点已被占用而被拒绝，于是列表里一行在线、一行
  已记住。1.6.0 在注册表里做了三件事：改名撞到「同主机 + 型号兼容」的记录就合并而不是拒绝；
  在线端点出现时会把同主机、已下线、型号兼容的旧记录就地改成新端口（旧端口留作别名）；
  启动读 `devices.json` 时自动合并历史遗留的重复条目并提示
  `设备记录里有同一台平板的重复条目，已自动合并`。

### 变更

- 版本号 1.6.0：`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`、
  `padlend-core/Cargo.toml`，前端默认状态与演示数据同步。
- 初次重连的等待窗口（等设备出现）由 40 秒缩到 20 秒，配合可取消的连接减少「干等」。

### 验证

- `cargo test`：532 passed / 13 ignored。新增
  `audio_is_skipped_on_android_below_eleven`、
  `rename_endpoint_merges_the_record_holding_the_new_port`、
  `adopt_live_endpoint_updates_the_old_record_in_place`、
  `adopt_live_endpoint_leaves_a_still_online_sibling_alone`、
  `merge_duplicates_folds_the_same_tablet_on_one_host`、
  `merge_duplicates_keeps_different_hosts_apart`。
- 前端 `vitest` 44 passed（新增「取消连接」用例），`tsc --noEmit` 通过。

## [1.5.0] — 2026-11-14

### 修复

- **无线端点过期后不再一直重试死地址**：`Engine::locate_devices()` 过去只由 RPC
  `devices.locate`（界面上的「查找设备」）触发，`device_candidates()` 又只读
  `devices.json`，所以平板换 IP/端口（重开无线调试、换网络）之后，会话会永远重试旧地址，
  每 30 秒刷一条 `TCP 端口不可达（已跳过，避免等待 adb connect 超时） (E101)`。
  1.5.0 把定位逻辑抽成 `wireless_targets()` + `relocate_wireless()`，由 `spawn_watcher`
  每 500 ms 顺带调用 `maybe_auto_relocate()`：仅当「未连接 + `device.auto_connect` +
  当前地址是无线端点」时，每 10 秒做一次 1.2 秒的静默 mDNS/ARP 查找；找到迁移后的地址就
  写回 `devices.json` 与配置（日志 `平板换了地址：旧 → 新（已自动更新）`），下一轮重连
  直接使用新地址。
- **连不上时给出可操作的提示**：连续 3 次定位落空只记一条
  `连不上平板：<地址> 无响应，局域网里也没有它的 mDNS 广播…`，不再让用户把「平板离线」
  误判成「新版本坏了」。

### 变更

- 版本号 1.5.0：`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`、
  `padlend-core/Cargo.toml`，前端默认状态与演示数据同步。

### 验证

- `cargo test`：新增 `wireless_serial_detection_matches_adb_endpoints`、
  `auto_relocate_is_a_noop_in_simulate_mode`，全套通过。
- 本机实测（`adb devices` 为空、EasyTier 虚拟网里没有平板）：服务日志在约 30 秒后
  出现「连不上平板…」提示，说明「平板不在线」能被明确看到。

## [1.4.0] — 2026-11-14

### 新增

- **可选的平板声音转发**：设置页新增 `misc.forward_audio`（默认关闭）。开启并重新连接后，
  平板按 scrcpy 的 `audio_source=output` 接管声音输出，Python 从音频 socket 读裸 PCM
  （48 kHz / 双声道 / 16-bit LE），经 `127.0.0.1` TCP 送到 Tauri 外壳；Rust 用 cpal
  在本机默认输出设备播放。平板自身不再外放，键鼠控制通道独立，不受音频缓冲反压影响。
- **音频播放器在 Tauri 侧**：新增 `src-tauri/src/audio.rs`，绑定随机本地端口，校验
  16 字节 `PLAU` 头，带 100 ms 起播预缓冲、1 s 上限和线性重采样；sink 断开只结束本次
  播放，不向主流程传播。新增 `tablet/audio.py` 负责读 scrcpy 音频并转发，sink 不可用时
  继续把音频读掉，避免控制通道被堵。

### 变更

- scrcpy 启动参数支持 `audio=true`，并保持 `video=false/control=true/raw_stream=true`；
  `audio=true` 时服务端先接受音频通道、再接受控制通道，握手顺序写错就会把
  控制流当 PCM。音频通道启动失败（如 Android 11 以下）会自动丢弃服务端并按
  `audio=false` 重连一次，不让可选功能拖死键鼠。
- 音频开关在连接建立时固定；修改设置只落盘并提示「重新连接平板后生效」，不会热切换
  已启动的服务端。

### 验证

- `pytest`：488 passed，3 skipped（新增音频转发、双通道握手顺序、sink 降级、
  `audio` 参数与仅控制回退用例）；`ruff check .`、`tsc --noEmit` 通过；
  `vitest run`：43 passed。
- 本机已用 VS 2022 Build Tools（MSVC 14.44 + Windows SDK 10.0.26100）完成
  `cargo check` 与 `cargo build`；GitHub Actions 仍会再跑一次。
- 未在真实平板上试听：当前环境没有可用的 Windows 音频端点；真机验收还需
  Android 11+ 平板与有声卡的 Windows。

## [1.3.0] — 2026-11-13

### 新增

- **设备注册表 `devices.json`**：设备身份不再用会变的 adb serial（无线地址是 `IP:端口`），
  而是优先 `ro.serialno`（先清洗 unknown/null/0 等无效值）生成稳定的 `hw:` id；读不到硬件号时用 `ep:` 临时记录，
  拿到硬件号后原地升级。一台设备可以挂 USB 和多个历史无线端点，换 Wi-Fi、换 IP、换调试端口后
  仍是一行。旧 `config.yaml` 的 `device.known/macs` 只在首次启动时迁移一次，之后不再读写。
- **按设备记录切换端点**：启动/重连时只在当前设备自己的端点间切换。当前端点优先，其余按
  `last_ok/last_seen` 排序；无线端点先做 0.6 秒 TCP 预检，通了才 `adb connect`（4 秒超时），
  避免一个失效地址把首连拖 40 秒。没有记录时才保留旧的 40 秒首连等待。
- **连接后校验硬件序列号**：读得到且与记录不一致时拒绝连接、给端点记失败并在日志说明，
  不会把另一台平板当成当前设备；读不到硬件号时按记录端点接受，避免少数 ROM 把用户锁死。
- **发现层利用 mDNS TXT**：`MdnsService` 的 serial/model 不再被丢弃，定位时先按硬件序列号匹配新
  IP，再按同 IP 新端口、MAC/ARP 兜底。
- **地址输入支持主机名与 IPv6**：添加设备接受 `host:port`、`[IPv6]:port` 和裸 IPv6（补默认端口），
  跨网或 VPN 只要电脑能访问调试端口即可；mDNS 自动发现仍通常只在同一局域网有效。
- **设备页显示最后在线日期，并按稳定 id 去重/保持选中**；端点迁移后不会丢当前选中设备。

### 变更

- `device.known` / `device.macs` 标为已停用，只用于 1.3.0 首次迁移；设备列表与离线行改由
  `devices.json` 生成，一台设备只占一行。
- 设备页「从列表移除」删除整条设备记录（含所有端点），不再只删一个 serial。
- 「保持平板亮屏」的临时熄屏超时从 int32 最大值调整为 5 小时；设置页明确提示会临时修改
  平板熄屏时间，用户可关闭。

### 验证

- `pytest`：478 passed，3 skipped（新增设备注册表、候选连接、IPv6/主机名、mDNS 硬件号，
  以及 teardown 单步失败注入、真实父进程退出、facts 轮询落盘用例）；
  `ruff check .`、`tsc --noEmit` 通过；`vitest run`：43 passed（新增 actions 错误分支用例）。

## [1.2.1] — 2026-11-13

### 修复

- **「保持平板亮屏」不再改开发者选项**：旧实现连接时执行 `svc power stayon true` 并改写
  `settings global stay_on_while_plugged_in`，断开后平板仍处于「充电时保持唤醒」，拔线就熄屏。
  1.2.1 改为只临时调大当前设备的 `settings system screen_off_timeout`：原值先原子落盘，
  断开/退出写回，进程崩溃则下次启动恢复；读取失败或原值不是数字时不修改系统设置。
  全程不碰 `stay_on_while_plugged_in` / `svc power stayon`。
- **删除没有实现的「显示指针幽灵」开关**：该功能只落地了配置字段、TS 类型、设置页 schema、
  mock 和文档，运行时没有任何绘制链路，属于空开关。1.2.1 删除开关与全部相关代码；
  旧配置里的 `ui.show_pointer_ghost` 在解析时静默丢弃，不触发「未知配置项」告警。

### 变更

- **穿回阈值默认值 120 → 80 px**：从平板边缘回 PC 需要反向拖动的距离缩短，同时保留
  防止边缘点按/晃动误交还的余量。旧配置里已显式写下的值不受影响。
- **设备页删除多余说明**：首页不再显示「连接平板后才会读取……保留一行」这段长说明，
  设备列表和详情本身已表达同样的信息。
- **首次向导由 5 步压成 3 步**：连接平板/USB 调试 → 检查 UHID → 完成。删除前端
  `wizardPushJar`、`wizard.push_jar` 与后端 `wizard.finish` RPC，以及「安装 adb / 检查并
  推送 scrcpy-server」步骤；adb 与 `scrcpy-server` 本就随安装包内置，向导文案已说明，
  用户不需要另外准备。`wizardFinish` 前端动作保留，只负责保存自动连接/收进托盘选项。

### 验证

- `pytest`：426 passed，3 skipped（新增 5 个回归用例）；`ruff check .`、`tsc --noEmit` 通过；
  `vitest run`：29 passed。

## [1.2.0] — 2026-11-13

### 修复

- **托盘「退出」只隐藏窗口，进程和 sidecar 继续跑**：1.1.2 的退出复用了窗口关闭路径，
  而 `ui.close_to_tray=true` 时 Tauri 的 `CloseRequested` 会 `prevent_close()` + `hide()`，
  所以点「退出」只是把窗口藏起来。1.2.0 新增显式 `quit_app` 命令：先同步停 sidecar，
  再 `app.exit(0)`；托盘菜单和托盘的 quit 事件都走这条路径，窗口关闭（X）仍按
  `close_to_tray` 的语义隐藏。`close_to_tray` 默认仍是 `false`，行为未变。
- **接管期 Win 键会把开始菜单盖在遮罩下，看起来像崩溃/黑屏**：`passthrough_keys`
  默认把左右 Win 放给 Windows，开始菜单弹出后被 topmost 遮罩挡住；鼠标点不进去，
  其余按键又被吞掉，用户只能强杀。1.2.0 在 Router 的 CAPTURED 状态无条件吞掉
  L/R Win 的 down/up（含 `vk==0` 的 scan code 路径），不转发平板、不进 keymap；
  `_swallowed_win` 锁存到 keyup，交还瞬间也不会漏掉松键。IDLE 下 Win 键行为不变。
- **崩溃/强杀后遗留孤儿遮罩**：遮罩窗口属于 Python sidecar；1.1.2 的建窗函数把
  `CreateWindowExW` 与 `SetLayeredWindowAttributes`/`ShowWindow`/`SetWindowPos` 放在
  一次调用里，超时重试会在调用线程再建一个未被跟踪的 topmost 窗口。1.2.0 把创建
  拆成「`create_mask_window` 拿 hwnd → 登记 → `configure_mask_window` 配置」，
  超时直接报错而不再重跑；启动时 `cleanup_orphan_mask()` 按窗口类名找到残留，
  先隐藏/关闭，必要时终止仍挂起的 sidecar，并复位 `ClipCursor`。
- **Python 关闭被守护线程截断**：`service.shutdown()` 以前只起一个 daemon 线程就返回，
  解释器退出会截断 `hotkeys.stop`/`runtime.stop`/`_mark_clean_exit`。现在 shutdown
  在调用线程串行执行并用锁防重；`Runtime.stop()` 也加了幂等保护，重复/并发调用安全。
- **Tauri 崩溃后 sidecar 变孤儿**：Rust 启动 sidecar 时注入 `PADLEND_PARENT_PID`，
  Python 每秒检查父进程；父进程消失就同步 teardown 后退出，不再等 stdin EOF。
- **首次运行误报「上次未正常退出」**：`_stale_cleanup` 以前用 `config.yaml` 是否存在
  判断是否运行过，但首次启动会先写默认配置。现在由调用方在写配置前传 `first_run`。

### 变更

- 托盘「退出」、窗口关闭（X）、`Ctrl+Alt+Q` 急停现在是三条明确不同的路径：
  quit 停 sidecar 后退出进程；X 按 `close_to_tray` 隐藏或停 sidecar 退出；
  急停只交还输入并释放遮罩，不退出程序。
- `bridge.shutdown()` 改为同步等待 sidecar 退出（上限 8s，覆盖遮罩线程最坏 5s），
  超时才 `kill()` 并用 `taskkill /T` 清进程树。
- 清理经全仓引用检索确认零调用的死代码：`constants.py` 的 13 个孤立常量
  （`APP_ID`、Qt 时代 `ASSETS_DIR`/`ICONS_DIR`、`RAW_QUEUE_MAXSIZE`、`KEY_QUEUE_MAXSIZE`、
  `CLIPCURSOR_WATCHDOG_S`、DWM 主题常量、`EVENT_NAMES`、`SAFETY_HOTKEYS`、
  `HEARTBEAT_INTERVAL_S`、`HID_MOUSE_REPORT_ID`）、`core/geometry.contains_rect/intersects`、
  `core/logsetup.logger_for`、`core/metrics.record_rtt` 别名、`core/state.IllegalTransition`、
  `win/dpi.py` 三个 awareness 常量、`win/hotkeys` 的 `MOD_SHIFT/MOD_WIN`、
  `win/rawinput` 的 `MOUSE_VIRTUAL_DESKTOP/RI_MOUSE_HWHEEL`、`config.default_config/save_config`
  和前端 `formatGain()`；`win/trayprobe.py` 保留为手工诊断模块，文档注明 runtime 无调用。
- 新增 `docs/PITFALLS.md`（开发期踩坑，按模块分节），`TROUBLESHOOTING.md`
  只保留用户可执行步骤，两处互链。

### 验证

- `pytest` 421 passed / 3 skipped（收集 424）（新增 Win 键锁存、遮罩先登记/配置超时、孤儿遮罩清理、
  adb 故障映射、UHID 半包、teardown 幂等/父进程看门狗/首启假阳性等用例）；
  `ruff check .` 通过。
- `vitest` 29 tests 通过（新增托盘退出走 `quit_app` 而非 `windowClose` 的用例）；
  `tsc --noEmit` 通过。
- **缺陷 A 的崩溃本身未能复现**：日志目录、WER 与事件查看器都没有 PadLend 的
  `crash-*`/`faulthandler-*` 记录，复现时桌面已锁屏无法回放。因此本轮只按已确认的
  Win 键输入路径和失效安全修复，不声称拿到了崩溃栈；现场若再出现，请按
  `docs/PITFALLS.md` 4.1 收集完整日志与 WER 报告。

## [1.1.2] — 2026-11-12

### 修复

- **接管交还后遮罩窗口残留：整块屏幕没有光标，所有点击被吞**（遮罩窗口线程归属的老问题）。
  1.1.1 的遮罩只在「创建它的那条线程」上处理 `WM_CLOSE`。从界面按钮进入接管时，这条
  线程是 RPC 线程池里的线程，**没有消息泵**——`PostMessage(WM_CLOSE)` 永远不会被处理。
  鼠标划到平板边缘自动交还恰好发生在 raw input 线程，于是 `ClipCursor` 已经复位、屏幕
  却还被一块透明的顶层遮罩盖着：看不到光标，点哪里都没反应，只能退出应用。
  现在遮罩窗口有专用线程（`padlend-mask-win`，daemon，自带 Win32 消息泵）：创建、
  `WM_SETCURSOR`、销毁都在该线程执行；释放时把 `DestroyWindow` 直接投递过去，不再
  依赖跨线程 `WM_CLOSE`（实测 9 ms 内销毁）。万一投递超时，退路是先 `ShowWindow(SW_HIDE)`
  把屏幕立刻让出来，再补发 `WM_CLOSE` 收尾。平台后端没有消息泵时（单测假实现）仍走原路径。

### 验证

- 真机复现原故障场景：在**没有消息泵**的线程创建遮罩、从另一线程释放。修复后遮罩在
  专用线程创建（线程 id 与调用方不同），释放 9 ms 完成，`EnumWindows` 剩余遮罩 0 个，
  光标恢复可见；修复前同一场景遮罩一直残留，且 `WindowFromPoint` 命中遮罩。
- `pytest` 全量通过（新增「跨线程释放必须落在遮罩线程、不产生 `WM_CLOSE` 残留」与
  「遮罩线程卡死时先隐藏窗口」两组单测）；`ruff check .` 通过。

## [1.1.1] — 2026-11-12

### 修复

- **接管期间电脑屏幕上仍出现鼠标指针**（电脑和平板各一个光标）：遮罩窗口没有稳定
  拿到 `WS_EX_TOPMOST`。实测安装版进程里 `SetWindowPos(HWND_TOPMOST)` 返回成功却
  不生效，遮罩被任务栏压住，`WM_SETCURSOR` 收不到，系统光标就重新显示出来。现在：
  遮罩扩展样式直接带 `WS_EX_TOPMOST`（创建即置顶）；创建后回读扩展样式校验并重试；
  每次接管复用窗口时重新置顶；接管期间每秒一次看门狗复查，丢了顶层位置或光标重新
  可见就立刻修复并记 `mask.repair` 日志。`cap.start` 现在以 INFO 输出遮罩诊断
  （`visible` / `topmost` / `clip` / `windows`），便于现场排查。
- **文案**：标题栏与「关于」不再把平板说成「第二块屏幕 / 第二块输入屏」，改为
  「跨设备共享键鼠无缝操作平板」——平板只共享键鼠，不占用显示器。

### 验证

- `pytest` 全量通过（遮罩新增置顶回读、复用置顶、看门狗修复等 6 项单测）；
  `ruff check .`、`vitest`、`tsc --noEmit`、`npm run build` 通过。
- 用打包后的 sidecar（`padlend-service.exe`，正是此前复现「双指针」的冻结进程）实测：
  手动接管与边缘接管期间遮罩扩展样式始终带 `WS_EX_TOPMOST`，系统光标全程隐藏；
  交还后遮罩窗口与 `ClipCursor` 锁均干净释放。
## [1.1.0] — 2026-11-12

### 变更

- **前端架构迁移**：PySide6/Qt 界面整体替换为 Tauri 2 + React 19 + TypeScript。
  Rust 外壳负责窗口/托盘/单实例/剪贴板/sidecar 生命周期；新增 `service/`
  以 NDJSON（stdin/stdout）把既有 `core/`、`tablet/`、`win/`、`config.py`
  暴露给前端，业务接口与状态机行为不变。
- **统一视觉规范**：`src/styles/tokens.css` 单一令牌源（两套主题、8px 间距、
  字体/圆角/控件高度），统一组件库与页面骨架；1180 / 900 / 700px 断点自适应，
  布局画布 SVG viewBox 随窗口缩放。
- **性能**：取消 1s GUI 轮询改事件推送；日志防抖 + 虚拟列表；画布拖动只改 DOM
  transform 且 rAF 合帧；慢任务全部移到服务进程线程池；设置草稿本地化；
  主题切换只改根 CSS 变量；路由/对话框按需分包。
- **架构治理**：诊断纯逻辑从 Qt 层上移到 `core/diagnostics.py`；设置页 14 个字段
  由 `configSchema.ts` 一份声明驱动；指标键名与 `core.metrics.snapshot()` 对齐；
  非法配置补丁现在整体回滚，不污染运行中的 Config。
- **清理旧代码**：删除 `ui/`（PySide6）、旧 GUI 测试与截图、旧截图/图标工具、
  `PadLend.spec`、Inno Setup 配置、旧版 `tools/release.py` 打包流程与 Qt 许可文本；
  `main.py` 瘦身为无头/服务组合根，`pyproject.toml` 与依赖文件去掉 PySide6。
- **发布工程**：CI 与 Release 工作流改为 Python 测试 + 前端测试 + Rust/MSVC 编译 +
  Tauri NSIS 安装包；`tools/release.py` 统一构建前端/sidecar/zip/校验和。

### 修复

- 旧版 `MetricsPanel._pick` 的别名猜测导致 `report_hz` / `backpressure` / `loss_pct`
  三个字段恒显示「—」；新前端直接消费后端键名 `raw_hz` / `backlog` / `drop_pct`。

### 验证

- `pytest` 全量通过（含新增服务协议端到端测试）；`ruff check .` 通过；
  `vitest` 28 项通过；`tsc --noEmit` 与 `npm run build` 通过；
  无头浏览器对构建产物截图覆盖 4 个页面、亮色主题与 900×700 窄窗口。

## [1.0.5] — 2026-11-11

### 新增

- **平板 → PC 剪贴板回传**：接管期间在平板上复制文本，Windows 剪贴板会跟着更新。
  沿用 `misc.clipboard_sync` 一个开关，不新增选项；设置页文案改成「双向同步」。
  控制通道增加常驻接收线程，按 scrcpy 5.0.1 的 device message 拆包
  （`CLIPBOARD` / `ACK_CLIPBOARD` / `UHID_OUTPUT`）：一次 `recv` 只到半条消息时
  保留缓冲区继续攒，未知类型或超过 256KB 判流断开并走既有重连。
  回写 Windows 剪贴板后 1 秒内只吞掉与远程文本**完全相同**的那次回显，用户紧接着
  复制别的内容仍然照常同步。

### 修复

- 控制通道此前只发不收，平板回传的字节一直堆在 socket 缓冲区里没人读；现在由接收
  线程消费。关闭连接时先置停止位、`shutdown` 再 `join`，避免接收线程卡在 `recv`。

## [1.0.4] — 2026-11-07

### 变更

- 「触发阈值」滑条下限从 10 px 降到 1 px；默认值从 40 px 改为 10 px。
  默认值更跟手，觉得一蹭就进时仍可在设置里调大。

### 修复

- 慢推兜底不再固定为 12 px，改为不超过 `arm_px` 的一半。否则默认阈值降到
  10 px 后，12 px 的兜底永远攒不到，慢慢推鼠标会超时回 IDLE。

## [1.0.3] — 2026-11-06

### 新增

- **每台设备、每个屏幕方向各记一份布局**：配置新增
  `layouts.devices.<设备身份>.landscape/portrait`，字段与全局 `placement` 相同。
  在布局页点「保存布局」时，除了更新全局 `placement`，还会写入当前设备和当前
  方向的 profile；旧配置没有这一段时继续使用全局 `placement`，无需迁移。
- **按真实朝向自动切换布局**：连接后保持一条 adb shell 常驻监听
  `dumpsys input` 的 Viewport orientation，约每秒检查一次；平板旋转时更新设备
  事实并通知界面，自动切到该设备该方向保存过的布局。设备身份优先用
  `ro.serialno`，读不到时回退 adb 序列号，USB 与无线调试共用同一份布局。
- 设备页刷新和启动探测不依赖朝向监听；监听复用一条常驻 adb shell，
  只读取 Viewport 那一行，不额外执行 `wm size` 或完整设备扫描。

### 变更

- 布局页不再支持“双击平板切换横竖屏”的预览：画布尺寸只认真机事实，避免
  手动双击与真实朝向不一致。提示文字改为“每台设备的横屏、竖屏布局分别保存，
  旋转平板会自动切换”。
- 同一台设备切到尚未保存过的方向时，保留当前摆位让用户继续调整并保存；
  换到另一台没有 profile 的设备时，回退到全局 `placement`。

### 修复

- 设置页移除「平板位置」分组后，画布右键菜单里的「对齐方式」仍然保留；
  它和拖动一样只改预览，需要点「保存布局」才落盘。

## [1.0.2] — 2026-11-06

### 修复

- **无线调试换端口后找不到设备**：Windows 上的 adb 经常没有 mDNS 守护进程
  （`adb mdns check` 返回 unavailable），旧逻辑只能去 `adb mdns services` 拿端口，
  拿到空表就失败，即使平板仍在同一 IP 上广播新端口。新增 `tablet/mdns.py`，
  用标准库直接查询 `_adb-tls-connect._tcp.local`，解析 SRV/TXT/A 记录拿到当前端口；
  启动探测与设备页刷新都会用上。adb 自带 mDNS 可用时仍优先用它，之后再用保存的
  MAC 和 ARP 表处理换 IP 的情况。
- **重复启动没有唤起已有窗口**：第二个实例以前只按窗口标题查找首实例，窗口收进
  托盘或标题变化时会静默退出，看起来像崩溃。现在首实例创建命名事件
  `Global\PadLend.Activate`，第二实例发事件请求首实例恢复窗口；监听线程只发 Qt
  信号，窗口操作仍在 GUI 线程。旧版本没有事件时保留标题查找兜底。
- **吸附边改由布局决定**：删除设置页的「平板位置 / 吸附边 / 对齐」分组，摆位只在
  「桌面布局」页调整，不再出现设置里的边与实际吸附加载段不一致的情况。
- **边缘穿越按实际接触判定**：进入前先用平板矩形检查鼠标压线点是否真的贴着平板，
  只允许从平板覆盖到的外轮廓段落入；不再把同朝向的整条显示器边缘都当成可穿越。
  修复了平板在 DISPLAY2 下方、同时压住 DISPLAY1 左下角时，DISPLAY1 整条底边都能
  穿过去、但从 DISPLAY1 左边靠近角落却进不去的问题。
- **布局页新增「保存布局」**：拖动、松手、右键对齐/移除都只生成预览，不再即时写盘；
  点「保存布局」才写入 `placement` 并立即用于边缘穿越。有未保存改动时标题旁会提示。
- **「适应窗口」改名「显示全部」**：按钮行为不变，仍是一次缩放到同时看见所有显示器
  和平板；滚轮缩放、`Ctrl+0` 恢复。

## [1.0.1] — 2026-11-06

### 变更

- 无线设备的 Wi-Fi MAC 从单一 `device.mac`（只记最近一台）改为
  `device.macs`（地址 → MAC，每台设备各存一份）。旧配置里的 `device.mac`
  在读取时自动迁移到当前 `serial` 对应的条目，用户无需手动改。
- 设备页的「刷新设备」除重新扫描 adb 外，还会用已保存的 MAC 在局域网里
  逐台查找；平板换了 IP 或无线调试端口时，列表里的旧地址会被新地址替换，
  MAC 一并带过去。程序内部切换页面触发的刷新不会启动这项查找。
- 修正定位器没有拿到 ARP 表的问题：保存的 MAC 在设备换 IP 时现在能真正
  通过 ARP 表匹配到新地址，而不是只依赖 mDNS。
- 后台读取 MAC 期间设备被删除时，不再把 MAC 写回配置。

## [1.0.0] — 2026-11-05

首个正式版本。功能行为与 0.3.19 一致，重点是发布工程、可诊断性与文档。

### 版本与构建

- 版本号收敛到唯一源 `padlend/__init__.py`（`__version__ = "1.0.0"`），
  `constants.VERSION`、GUI 底栏、向导、关于对话框与 exe 版本资源均从它派生；
  修正此前 `constants.py`（0.3.19）与 `pyproject.toml` / `padlend/__init__.py`（0.3.18）漂移。
- 发布物从 onefile 改为 **PyInstaller onedir**：`dist\PadLend\`（exe + `_internal\` + `LICENSES\` +
  `THIRD_PARTY_NOTICES.md`），发布 zip 约 52 MB；首次启动不再解包到 `%TEMP%` 或 exe 目录。
- 新增 `tools/release.py`：一条命令完成 onedir 构建、zip、SHA256SUMS、可选 Inno Setup 安装器
  与可选代码签名（未提供证书时明确跳过并提示未签名）；CI 增加 ruff + pytest，Release 工作流
  构建并上传 zip / setup / SHA256SUMS.txt。
- exe 写入版本资源（FileVersion 1.0.0.0、ProductVersion 1.0.0、产品名、版权），
  Windows 文件属性里不再是空白。

### 稳定性与可诊断性

- 新增崩溃兜底：`sys.excepthook` / `threading.excepthook` 写
  `logs\crash-YYYYmmdd-HHMMSS-<pid>.log`（版本、argv、异常线程 traceback 与线程名）；
  `faulthandler` 捕获原生崩溃写 `faulthandler-*.log`（全线程栈）；启动失败弹窗并落盘。
- 日志轮转：`padlend.log` 单文件 2 MB、保留 3 个轮转文件，长时间运行不再无限增长。
- 配置损坏恢复：YAML 语法错误、非映射、版本非法/过新、字段越界时，原文件另存为
  `config.yaml.bad-<YYYYmmdd-HHMMSS>`（不覆盖旧备份）并加载默认值，不再启动即崩。
- 诊断包脱敏：序列号、IP、MAC、用户名、用户目录默认替换为占位符；导出 zip 含
  `diagnostics.txt`、`meta.json`、adb 输出、dumpsys 片段与最近 512 KB 日志。
- adb server 所有权：只停止由 PadLend 自己启动的 adb server，不再误杀用户/IDE 正在用的实例。
- scrcpy-server jar 在推送前按 `vendor/SHA256SUMS` 校验，不一致抛 E103 并提示重新下载，
  不带病启动。

### 界面与文档

- 新增「关于 PadLend…」：版本、许可证摘要、第三方许可文件、打开日志目录；托盘菜单增加
  「打开日志目录…」。
- 重新生成四张界面截图（1280×820，离屏渲染，脚本 `tools/make_screenshots.py` 可重复执行），
  替换 0.1.0/0.2.5 时期的旧图。
- 修复布局页适配视图时的裁剪：平板位于桌面包围盒之外时，自动扩展场景矩形，
  右侧平板与边缘吸附提示不再被截断。
- README 按 1.0.0 重写：下载/校验、SmartScreen、onedir 目录、安装器、配置全字段、日志与诊断、
  已知限制；删除已移除的剪贴板热键与 exe 同级 `.padlend\` 描述，修正 `exit_overflow_px` 默认值。
- UHID 文案改为硬条件：不可写就无法创建虚拟鼠标/键盘，删除“退回绝对坐标模式”的旧说法。
- 修复 `device.auto_connect` 与向导完成页复选框此前不生效的问题：关闭自动连接后启动停留在设备页，
  向导里的“自动连接 / 关闭时收进托盘”会写回配置。
- TROUBLESHOOTING / VERIFICATION / DESIGN 同步：补 SmartScreen、jar 校验失败、日志路径与
  脱敏说明；删除不存在的“释放鼠标捕获”入口与 `ui.tray_hint_shown`；新增 1.0.0 发布验收清单。
- 新增 `THIRD_PARTY_NOTICES.md` 与 `LICENSES/`，随发布包分发第三方许可证原文。

## [0.3.19] — 2026-11-05

### 变更

- 移除启动时的托盘位置气泡，以及点 X 收进托盘时的“已最小化到托盘”气泡。
  `ui.tray_notifications` 保持默认开启，继续控制“诊断摘要已复制”这类其余气泡。
- 删除 `ui.tray_hint_shown` 配置项；旧配置里已有的该键会被忽略。

### 测试

- `tests/test_ui_smoke.py`：收进托盘不再发送气泡；托盘注册与退化逻辑保持原样。

## [0.3.18] — 2026-11-05

### 修复

- **托盘图标的「注册成功」不再靠 Qt 自说自话**：0.3.16/0.3.17 的日志里一直是
  `available=True visible=True`，但图标可能根本没被外壳接受。新增
  `win/trayprobe.py`：挂一个 message-only 的探针图标、立刻摘掉，用
  `Shell_NotifyIconW` 的返回值当判据。
  - 启动日志改为
    `tray shown: qt_visible=… native_ok=… err=… entries=… self_entry=…`；
    启动 1.2 秒后再复核一次（`tray recheck after startup -> …`）。
  - 隐藏窗口前用探针复核（`ensure_visible`）；被拒时不再把窗口藏进“找不到”
    的状态，改为最小化到任务栏，并在底栏写明原因与错误码。
  - Windows 11 默认把新图标收进任务栏右下角的「^」溢出区：首次启动弹一次
    位置提示（`ui.tray_hint_shown` 记录已弹过），设置页的「关闭窗口时最小化
    到托盘」说明也补了这一句。

### 测试

- `tests/test_ui_smoke.py`：探针判定（`probe_registration` 返回 False → 不
  隐藏、返回 True → 隐藏）、退化最小化时的底栏文案、首次提示只记一次。
- 全量 411 passed, 3 skipped；`tools/acceptance.py` 33 项 0 失败 3 跳过。

## [0.3.17] — 2026-11-05

### 修改

- **设置页删掉「偏移」和「角优先」**：这两个选项看不出效果，也解释不清。
  - 偏移原本只是「布局」页上平板贴着那条边的位置，**不参与穿入/穿出的坐标映射**；
    现在改为在「布局」页直接拖动平板，不再单列滑条。
  - 角优先原本是「角落同时命中两条边时优先哪条」，默认已经按移动方向自动裁决；
    想临时改一边，在「布局」页拖动时按住 Shift 即可，不再单列下拉框。
  - 配置文件里 `placement.offset` / `placement.corner_priority` 仍保留（画布拖动会写），
    旧配置继续有效。

## [0.3.16] — 2026-11-05

### 修改

- **上报频率改成四个固定档**：设置页从滑条换成下拉框，只给 125 / 250 / 500 / 1000 Hz。
  旧配置里的任意值（例如 998）在加载时取最近的档位并记一条 issue；`motion.report_hz`
  不再接受中间值。
- **穿回阈值默认值 24 → 120 px**：在平板边缘点按/轻微晃动不再把光标误交还给 PC；
  代价是从平板边往回拖的时间稍长一点（设置页仍可在 4–120 之间调）。
- **托盘图标换成品牌标**：以前只是一个状态色圆点，缩到 16px 后看不出是哪个程序，
  很容易被当成系统图标（“在托盘里找不到 PadLend”多半就是这个）。现在图标是品牌标
  「P」，24px 以上再在右下角叠一颗状态色小点（灰未连接 / 绿空闲 / 红接管中 / 黄故障）；
  16/20px 只留品牌标，保证缩到通知区大小仍然认得出。
- **关闭到托盘更可靠**：隐藏主窗前先确认托盘图标真的挂在通知区
  （`TrayController.ensure_visible()`），挂不上就退化成最小化，避免窗口藏进
  “找不到图标也找不到窗口”的状态；日志新增 `tray shown` / `tray ensure_visible` /
  `tray icon is not visible; minimized …`，下次可据此判断是没注册还是被系统收进
  任务栏右下角的「^」溢出区。气泡提示也补上了「找不到就点 ^ 或重新运行 PadLend」
  的说明——重新运行会通过单实例互斥量唤回已隐藏的窗口。

### 测试

- `test_report_hz_is_four_fixed_choices`、`test_exit_threshold_default_is_120`、
  `test_report_hz_snaps_to_a_fixed_choice`，以及托盘不可见时退化成最小化的
  `test_request_close_minimizes_when_tray_icon_is_invisible`。
- `tools/acceptance.py` 33 项 0 失败 3 跳过（阈值改大后原有边界用例改用
  `C.EXIT_OVERFLOW_PX + 10` 的相对位移）。

## [0.3.15] — 2026-11-05

### 修改

- **删掉「剪贴板」快捷键（Ctrl+Alt+V）**：0.3.14 起剪贴板同步已经在勾选后自动工作，这个热键只是把同一段文本再写一次，留着反而让人以为同步要手动按。
- `hotkeys.clipboard` 配置字段一并移除；旧 `config.yaml` 里残留的 `clipboard:` 行会被忽略（不会报错），下次保存时自然消失。
- 设置页「⚡ 快捷键」组只剩「接管/交还」「急停」两行。
- `SET_CLIPBOARD` 的 `paste` 字节固定为 0：只写剪贴板、不触发粘贴，也不产生任何按键事件。

### 测试

- 删除与新行为冲突的旧断言；`tests/test_clipboard.py` 断言写剪贴板后 `inject_text` 从未被调用。
- 新增 `tests/test_ui_smoke.py::test_settings_panel_has_no_clipboard_hotkey`（设置页没有 `clipboard_edit`、`_field_widgets` 里没有 `hotkeys.clipboard`）。
- `tools/acceptance.py` 33 项，0 失败，3 跳过。

## [0.3.14] — 2026-11-05

### 修复 / 改进

- **剪贴板同步改为自动**：勾选「⚙ 杂项 → 剪贴板同步」后，进入接管时同步一次，接管期间每次在 PC 上复制都会自动同步到平板，不需要再按快捷键；`Ctrl+Alt+V` 改成「立即粘贴一次」，只给需要往输入框贴文本的场合用。
- **改用 `SET_CLIPBOARD` 协议（type 9）**：不再用 `INJECT_TEXT`。后者在服务端会被 `KeyCharacterMap.getEvents()` 翻成真实按键事件，等于把剪贴板当键盘打进平板前台 App（刷抖音命中 `R` 就是「不感兴趣」）。`SET_CLIPBOARD` 只调 `setPrimaryClip()` 写剪贴板，不产生任何按键，所以自动同步是安全的（scrcpy 5.0.1 服务端已支持该消息）。
- 说明文字同步更新：快捷键条目改成「立即粘贴」，勾选项说明写清「进入接管 + 每次复制自动同步、不敲键盘」。

### 测试

- 新增 `tests/test_protocol.py::test_set_clipboard_packs_sequence_paste_and_text`（逐字节钉死 `sequence(8) paste(1) len(4) utf8`）与 `::test_set_clipboard_defaults_to_paste_off`。
- `tests/test_clipboard.py` 改为断言写剪贴板路径：4KB 截断、开关、空串、`paste` 透传，并断言不再产生 `inject_text`。
- `tests/test_ui_smoke.py`：勾选时进入接管会排队同步、未勾选不排队、`dataChanged` 只在接管期间触发。
- `tools/acceptance.py` 新增「剪贴板同步只写平板剪贴板（不敲键盘）」：33 项，0 失败，3 跳过。

## [0.3.13] — 2026-11-05

### 新增

- **设备列表**：设备页标题从「可用设备」改为「设备列表」，只列已经通过 ADB 授权的设备（USB 或无线）；说明文字写清了这一点。
- **从列表移除**：选中一行「上次连接的设备」后可点底部的「从列表移除」，只删记忆列表（`device.known`），不会断开正在连接的设备。当前在线的设备没有这个按钮。
- **启动时自动找回上次的设备**：打开窗口约 0.4 秒后在后台探测上次那台无线平板，顺序是 ① 原 `ip:port` 做一次 TCP 连接；② 换了端口就查 `adb mdns services` 找新端口；③ 换了 IP 就按上次记下的 Wi-Fi MAC 查系统 ARP 邻居表找它现在挂在哪个地址；④ 都不行才在列表里标「不在线」。命中新地址时自动切换并记住。
- **记住平板 Wi-Fi MAC**：连接成功后后台读一次 `/sys/class/net/wlan0/address`（退路是 `ls /sys/class/net` 后逐个读），存进 `device.mac`，供换 IP 时找回。

### 改进

- **设置项不吃滚轮**：设置页的组合框和滑条不再响应鼠标滚轮（滚动页面时指针停在控件上会顺手改掉选项，实测把「布局」从 US 滚成 UK）；滚轮现在只会滚动页面。
- **设置说明重写**：19 条说明从“一句话概念”改成“是什么 + 什么时候调 + 例子/默认值”，例如吸附边会说明平板在电脑下面该选哪项、上报频率什么时候该降。

### 测试

- `tests/test_locator.py`（新，11 例）：地址拆分、MAC 归一、mDNS 解析、ARP 表解析、`locate()` 的在线/换端口/换 IP/缺端口/离线五种结论。
- `tests/test_adb.py`：`wifi_mac()` 读 `wlan0`、扫描接口兜底、非法输出返回空串。
- `tests/test_ui_smoke.py`：标题是「设备列表」、记忆行可移除（含 `device.serial` 改指下一条）、探测结论显示在记忆行、设置页控件忽略滚轮。
- 全量 398 passed, 3 skipped；`tools/acceptance.py` 32 项 0 失败 3 跳过。

## [0.3.12] — 2026-11-05

### 新增

- **关闭窗口的行为可选**：设置页「⚙ 杂项」新增「关闭窗口时最小化到托盘」。勾选后点窗口 X 只收进系统托盘（弹一次气泡，进程继续在后台跑），从托盘菜单选「退出 PadLend」才真正退出；不勾选（默认）保持原来的“点 X = 完全退出”。配置键 `ui.close_to_tray`。
- 关窗入口统一成 `MainWindow.request_close()`：原生 `WM_CLOSE` 过滤器、`closeEvent`、托盘「退出」都走同一条判定，重复触发是幂等的。

### 测试

- `tests/test_ui_smoke.py`：`ui.close_to_tray` 默认值与存盘往返；设置页勾选后保存会写进文件；设置打开且托盘可用时 `request_close()` 只隐藏不退出、设置关闭时立即退出、托盘不可用时即使勾选也退出。
- 全量 380 passed, 3 skipped；`tools/acceptance.py` 32 项 0 失败。

## [0.3.11] — 2026-11-05

### 新增

- **设备记忆**：连接过的设备会记进 `device.known`（新的在前，最多 8 条），设备页在它当前扫不到时也列一行「上次连接的设备」，点「连接此设备」即可重连。无线设备重连前会先补一次 `adb connect`，平板重启换了端口也不会干等到超时。
- **记住上次设备**：启动时即使 adb 看不到它，列表里也还留着那一行，不再“一开软件上次的设备就没了”。

### 修复

- **启动位置**：每次打开都摆到当前屏幕可用区域的正中间（`MainWindow.center_on_screen()`，`main.py` 在 `show()` 后调用）。
- **图标不统一**：`assets/padlend.ico` 重新用运行时那套 `brand_pixmap` 画法渲染（`tools/make_icon.py`，10 档尺寸），exe 图标与窗口/任务栏图标现在是同一枚。小尺寸写 BMP/DIB 条目、只有 256 用 PNG——全 PNG 的 ICO 在资源管理器里可能沿用旧缓存或显示空白；资源管理器仍显示旧图标时，删掉图标缓存或把 exe 改名/换目录即可。

### 测试

- `tests/test_config.py`：`device.known` 存盘往返、缺省为空、怪类型能被强转成字符串。
- `tests/test_ui_smoke.py`：设备页记忆行渲染且不与扫描结果重复、`_remember_device` 去重/上限/排序、`center_on_screen` 落在屏幕中心、`assets/padlend.ico` 结构与尺寸校验。
- `tools/acceptance.py` 32 项 0 失败。

## [0.3.10] — 2026-11-05

### 修复

- **进接管时平板被“敲”了一下（抖音里命中 R = 不感兴趣）**：`misc.clipboard_sync` 默认打开，而每次进入接管都会把 PC 剪贴板整段 `INJECT_TEXT` 过去；服务端把文本用 `KeyCharacterMap.getEvents()` 翻成**真实按键事件**打进当前焦点窗口，于是刷抖音时剪贴板里的 `` R `` 就成了快捷键，输入法/提示条也跟着闪一下。现在**接管瞬间不再发送**，剪贴板只在用户显式按 `Ctrl+Alt+V` 时发送（`docs/DESIGN.md` 6.8 同步更新）。

### 测试

- `tools/acceptance.py` 新增「进入接管不会向平板打字」：断言假平板既没收到 `texts` 也没收到 `keys`。
- `tests/test_ui_smoke.py` 新增 `test_entering_capture_does_not_push_the_clipboard`：`IDLE → CAPTURED` 不得触发 `clipboardSyncRequested`。

## [0.3.9] — 2026-11-04

### 修复

- **还没滑到平板顶边就穿回电脑**：平板是相对设备，系统不暴露指针坐标，位置只能由 PC 端镜像。镜像从 `(0,0)` 起步，设备上的指针却可能停在屏幕中间，于是进入时那一串 warp 只把「镜像」送到了入口边，真实指针还在里面；用户往里推一点再拉回来，镜像先碰到边界就交还了光标。现在进入接管时沿入口边法线补一段**整轴位移**：设备在边界会丢掉多余的位移，最坏也只是指针贴着边停住，镜面与真实位置就此对齐，之后每一次进出都从同一条边开始计数。

### 测试

- `tools/acceptance.py` 增至 31 项断言（新增「进入时把指针顶到入口边」，实测 `sweep=-1520 need=768`），0 失败 3 跳过。
- 368 passed, 3 skipped；新增路由器用例断言入口补位覆盖整轴且落在边界上。

## [0.3.8] — 2026-11-04

### 修复

- **穿屏时平板上某个按钮被按了一下（0.3.7 之后仍然出现）**：进入接管时不再假设平板还停在前一次会话的松键状态——队列里先补一条 `buttons=0` 的全松再发 warp，把异常退出/重连/换设备遗留的「左键按着」清掉，否则进入后的第一次位移会被平板当成拖拽、松手就点中控件。

### 诊断

- `tablet.session` 在按键状态变化时打一条 `tablet.mouse.btn 0x…`，接管期按下/抬起同时记 `cap.btn`、`cap.cursor`、`cursorwatch.btn`。用户报「平板上按钮被触发」时，这一组日志能直接区分：真的是我们发出去的按下，还是 Raw Input 停摆后由 `GetAsyncKeyState` 补的按下，或者压根与我们无关（平板侧的 hover 效果）。

### 测试

- `tools/acceptance.py` 增至 30 项断言（新增「进入时先补一条全松」），0 失败 3 跳过。
- 367 passed, 3 skipped；新增 `tests/test_session_mouse.py`（按键日志只在变化时打、滚轮标志位不会落进 HID 报告）与路由器入口全松用例。

## [0.3.7] — 2026-11-04

### 修复

- **右上角 RTT 一直是 0ms**：`Metrics.record_latency()` 从来没有调用方，延迟样本永远为空，`snapshot()` 又把"没有样本"报成 `rtt_ms=0.0`，界面就把它当真实值显示成「RTT 0ms」。现在每条鼠标报告入队时打时间戳、写入 socket 成功后记一次延迟（设备端没有 ack，量的是"输入进队 → HID 写入成功"这一段），并且**没有样本时整个 `rtt_ms/p50_ms/p95_ms` 键都不出现**，界面显示「RTT —」。
- **穿屏瞬间会触发一下平板上的按钮**：按住鼠标在平板上拖动时退出接管/断连/故障，路由器只发键盘"全松"、不发鼠标"全松"，平板就一直保留「左键按着」；下次穿屏的位移被当成拖拽，松手时正好点中入口处的控件。现在退出接管、emergency stop、FAULT、`stop()` 四条路径都会补发 `buttons=0` 的鼠标报告。

### 测试

- `tools/acceptance.py` 增至 29 项断言（新增「指标里有真实 RTT 样本」「按住离开平板后不再有拖拽位移」「重新进入时平板没有残留按下」），0 失败 3 跳过。
- 364 passed, 3 skipped；新增路由器用例覆盖延迟采样与交还时的全松报告。

## [0.3.6] — 2026-11-04

### 新增

- **`--simulate`：没有平板也能跑完整链路**。用内存里的假平板（`tablet/simulated.py`，含假 ADB）替代 scrcpy/adb，设备页会列出并连接一台「Simulated Tablet」，穿透、点击、拖动、交还都照常走真实状态机与遮罩。
- **`tools/acceptance.py`：agent 可自证的端到端验收**。24 项断言覆盖「接管 → 遮罩吞 `WM_SETCURSOR` → `ClipCursor` 钉在边缘条 → 单击/连点/双击不踢出 CAPTURED → 拖动持续上报 → 交还后遮罩销毁并解锁」，退出码即结论；`--json` 输出可存档。本机光标不可注入/不可观测时会明确 SKIP，而不是假装通过。
- **`cap.cursor` 诊断日志**：接管期每次按下/抬起记录 `visible=… clip=… windows=… active=…`，用来分辨"电脑上又冒出鼠标"是遮罩被拆、锁被系统收回，还是外部程序把光标显示回来。

### 修复

- 设备列表每行只显示型号、序列号被省略号吃掉：`QListWidget::item` 的样式规则让默认代理只画一行，改为「型号 + 序列号/传输/状态」两行行部件。
- 设备列表在 QSS 下与 `--simulate` 的假设备一起首次有了真实内容，顺带修掉行内边距导致的第二行被裁切。

### 测试

- 361 passed, 3 skipped；`tools/acceptance.py` 24 项 0 失败（3 项因本机光标不可观测而 SKIP）。

## [0.3.5] — 2026-11-04

### 新增

- **设备页「添加设备」（无线调试）**：设备列表右上角新增入口，填平板「无线调试」里的 IP 与端口即可 `adb connect`；首次配对时加填 6 位配对码，主按钮随之变成「配对并连接」（先 `adb pair` 再 `adb connect`）。
- 地址容错：可粘贴 `adb connect 192.168.1.8:5555`、`adb://…`、`tcp://…` 这类整行，自动去前缀、去引号、缺端口补 5555；格式不对当场在对话框里提示，不发起后台任务。
- 空状态提示拆成 USB / 无线两行，直接告诉用户端口随平板重启会变、该点哪里。

### 修复

- **「未检测到设备」时无从下手**：无线调试的端口每次重启平板都会变，旧版只会对着配置里失效的 `192.0.2.10:37495` 每 40s 重连失败。现在可手动添加/改地址，失败原因直接显示在设备页顶部。
- **顶栏与系统标题栏重复**：删掉顶栏的「—」「×」（系统标题栏本来就有最小化/关闭），标题栏图标由绿色状态圆点换成品牌标；顶栏只留菜单、设置、明暗切换三个按钮。
- **退出后仍有后台残留**：
  - 关闭主窗口现在等于退出应用（原先只是藏到托盘，进程、Raw Input 线程、adb 一直留着），托盘「退出 PadLend」走同一条路径；
  - 模态对话框（添加设备/诊断/向导）开着时点 X，Qt 会拒绝关闭请求、`closeEvent` 根本不触发，进程就留在后台——新增原生 `WM_CLOSE` 过滤器接管退出；
  - 退出时顺带 `adb kill-server`，不再遗留 fork-server 进程；清理流程幂等，`aboutToQuit` 与 `finally` 双重触发也只跑一次。

### 测试

- 355 passed, 3 skipped（新增 `normalize_address` 参数化、`connect`/`pair`/`kill_server` 失败路径、添加设备对话框校验与按钮文案切换、顶栏不再有最小化/关闭按钮）。
- 实测：源码与打包版关闭窗口后进程退出、`adb server 已停止`；模态对话框打开时发 `WM_CLOSE` 同样退出。

## [0.3.4] — 2026-11-03

### 修复

- **鼠标偶尔无法从平板返回**：移除“先深入平板 160px 才能返回”的入口保护；出口只判断入口边、连续外推阈值和平板拖拽状态。角落现在直接检查入口边坐标，不再被单边命中优先级遮挡。
- **向下穿屏触发意外拖拽**：穿屏前已经按住的按键不再于平板入口重新按下，物理松键后才恢复按键转发；Raw Input 静默期间由系统按键状态补齐漏掉的松键。
- **松键报告可能被队列丢弃**：真实全零松键报告与空闲心跳显式区分，发送队列达到软阈值后仍保留全部真实报告；主动断开后停止无意义的心跳。
- **跨屏合并边锁错显示器**：按实际穿越位置选择 `ClipCursor` 所在显示器；补齐 `PostMessageW` 的 64 位句柄签名。

- **系统光标被永久隐藏（只有开始菜单能看到）**：0.3.3 用进程级 `ShowCursor(FALSE)` 计数隐藏光标，遮罩窗口又可能因为跨线程 `DestroyWindow` 失败而泄漏；任一计数/窗口失衡都会让整个桌面看不到光标，只有开始菜单等更高层窗口能绘制自己的光标。
- 现在彻底移除 `ShowCursor`：光标只由遮罩窗口的 `WM_SETCURSOR` → `SetCursor(NULL)` 隐藏，遮罩销毁即恢复。
- 跨线程释放改为 `PostMessageW(WM_CLOSE)`，由创建窗口的线程执行 `DestroyWindow`；`Runtime.stop()` 调整为先释放遮罩、再停 Raw Input 线程，保证窗口所属线程仍能处理关闭消息。
- 新增回归测试：`set_cursor_hidden` 不再触碰 `ShowCursor`；跨线程 release 使用 `WM_CLOSE`；真实遮罩 show/hide 后 `GetCursorInfo.flags` 从 0 恢复为 1。

### 测试

- 334 passed, 3 skipped；`ruff check .` 全绿。

## [0.3.3] — 2026-11-03

### 修复

- **点击输入框后兜底接管失效（滑不进平板）**：0.3.2 把兜底事件注入 rawinput 线程时，同时刷新了“真实 Raw Input 最近事件时间”，导致 CursorWatch 误以为 Raw Input 已恢复，每 250ms 才补一帧；ARMING 的 80ms 窗口必然超时，表现为一直 `arm.fail timeout accum=0`。
- 现在注入事件不再刷新该时间戳：Raw Input 静默期间兜底按 20ms 连续补帧，Raw Input 一恢复立即停止；新增回归测试。

### 测试

- 326 passed, 3 skipped（新增“注入不刷新 Raw Input 年龄”测试）。

## [0.3.2] — 2026-11-03

### 修复

- **接管后无法穿回、点击后黑屏卡死**：0.3.1 的光标兜底在轮询线程直接调用 Router；若接管正是由兜底事件触发，全屏遮罩窗口会归属没有消息泵的轮询线程。窗口无法处理鼠标消息，点击后整个应用挂起（Windows AppHang），同时 PC 光标被隐藏、平板指针停住，表现为“两边光标都消失、无法回电脑”。
- 兜底事件改为注入 Raw Input 线程再分发（`RawInputSource.inject()` + `WM_APP` 唤醒），遮罩窗口始终归属有消息泵的线程；新增线程归属回归测试。

### 测试

- 325 passed, 3 skipped（新增注入事件在 rawinput 线程分发、停止后拒绝注入两组测试）。

## [0.3.1] — 2026-11-03

### 修复

- **点击 Windows 输入框后无法再滑入平板**：部分焦点/桌面切换会让 Raw Input 在最后一次按键事件后静默（日志中不再有 `cap.start`/`arm.fail`，但系统光标仍在移动）。新增 `win/cursor_watch.py`：仅在 Raw Input 超过 250ms 没有事件时轮询绝对光标位置并合成 `RawDelta`，交给 Router 继续做边缘判定；Raw Input 恢复后立即让位，不重复计数。日志以 `cursorwatch.fallback` 记录兜底启用。
- 按键位图由 `GetAsyncKeyState` 补齐，避免兜底期间丢失按住状态。

### 测试

- 322 passed, 3 skipped；新增 CursorWatch 的静态 Raw、Raw 正常、CAPTURED 跳过三组测试。

## [0.3.0] — 2026-11-03

### 修复

- **换一块显示器就无法接管**：配置里的吸附段在多屏桌面上只是一块屏的一条边；用户在另一块屏的同朝向边缘（例如主屏底部）向外推时，Router 因“边不匹配”直接静默返回。现在只要方向相同，会自动把摆位切换到光标所在的那条边（`router.placement_adopt`），平板只有一块，用户不需要记住上次摆在哪块屏。
- 配合 0.2.9 的慢推兜底（`arm_slow`），打字后慢慢向下推也能接管。

### 测试

- 319 passed, 3 skipped；新增跨显示器同朝向边缘自动接管测试。

## [0.2.9] — 2026-11-03

### 修复

- **打字后/慢推时无法接管**：ARMING 原来只给 80ms 攒 40px（相当于要求 500px/s 的甩动速度），轻推或从静止慢慢压到屏幕边缘时会被判超时；日志中实际只攒到 19px。现在超时前若已向外推出 ≥12px，仍会接管（`arm_slow`），不再依赖甩动速度。

### 测试

- 318 passed, 3 skipped；新增慢推接管回归测试。

## [0.2.8] — 2026-11-03

### 修复

- **拖拽刚开始就中断**：发送线程在队列为空时每帧发心跳 `[0,0,0,0]`，把按住的左键持续冲成“松开”，Android 随即结束拖拽。心跳现携带当前按键位图（CAPTURED 期间），非 CAPTURED 仍发全零；新增 `cap.btn` 与 `cap.start`/`cap.end` 的 `buttons=` 日志便于取证。

### 测试

- 317 passed, 3 skipped；新增心跳保持左键按下的回归测试。

## [0.2.7] — 2026-11-03

### 修复

- **滚轮过快**：Windows 一格滚轮是 120 单位，HID 一格是 1；此前把 120 原样写进报告，平板上会滚动 120 格。现按 120 单位累计换算成 1 格并保留余数（鼠标与 `--headless` 路径一致）。
- **键盘转发阻塞鼠标**：键盘发送从 Router 锁内移到锁外，socket 写入变慢时不会再卡住 Raw Input 的鼠标事件。
- **键盘操作后无法再次接管**：键盘输入或回程去抖结束时刷新一次绝对光标，避免 `_pc_cursor` 长期停留在旧位置；同时为接管失败增加 `arm_skip` 诊断日志（仅 debug）。
- **左键拖动**：按住鼠标键期间不再评估出口，避免拖动/框选时把指针推回入口边就跳回 PC；补充按钮位持续上报与拖动不中断的回归测试。

### 测试

- 316 passed, 3 skipped；新增滚轮换算、键盘锁外发送、按键位拖动上报、拖动期间不穿回测试。

## [0.2.6] — 2026-11-03

### 界面

- **每个设置都有中文说明**：平板位置、手感、键盘、快捷键、杂项下的所有控件都增加一行次要色说明，解释作用、方向与推荐值，不再只靠控件名猜测。
- **新增“进入保护”滑杆**：对应 `motion.entry_guard_px`，可直接调整“进入平板后先向内移动多少像素才允许穿回”，设为 0 可关闭；此前只能手改配置文件。
- 杂项改为两列排布，托盘/指针幽灵与剪贴板/保持亮屏分别对齐，右侧不再大片留白。

### 测试

- 310 passed, 3 skipped；设置页说明与进入保护控件通过 UI 冒烟测试。

## [0.2.5] — 2026-11-03

### 界面

- **设置页不再挤在左侧**：改用左右两列等分布局（平板位置/键盘 | 手感/快捷键，杂项跨两列），设置项铺满可用宽度；去掉外层重复滚动与 760px 限宽，也去掉与页面标题重复的面板内标题。
- “保存设置”改为通栏按钮，滚动区只包设置内容，长页面滚动更自然。

## [0.2.4] — 2026-11-03

### 修复

- **无线调试已开但设备列表为空**：Android 17 的 ADB 在 mDNS 重名时会把 serial 打成 `adb-xxx (2)._adb-tls-connect._tcp`，第二列因此不是 `device`。旧解析直接丢弃该行，而界面只认在线设备，于是“adb 明明看得到、PadLend 却检测不到”。现在按已知 state 的位置回拼 serial（`adb -s` 接受带空格的 serial），不再误丢。
- 同一台平板同时以 mDNS 串名和 `ip:port` 出现时，优先保留可直接使用的 `ip:port`，设备列表只显示一条；纯 mDNS 设备仍保留。
- mDNS 形式的 `adb-..._adb-tls-connect._tcp` 现在正确识别为无线而非 USB。
- 无线调试重启后 mDNS 串名会变化，配置里的旧 serial 可能失效；若此时只有一台在线设备，自动改用该设备，不再一直 `E101/FAULT`。

### 测试

- 310 passed, 3 skipped；新增“仅 mDNS 带空格串名仍保留”“旧 serial 回退到唯一在线设备”等回归测试。

## [0.2.3] — 2026-11-03

### 修复

- **双指针**：接管期遮罩不再使用 `WS_EX_TRANSPARENT`，窗口过程处理 `WM_SETCURSOR` 并调用 `SetCursor(NULL)`；`CursorMask.show()` 同时通过 `ShowCursor(FALSE)` 隐藏系统光标，`hide()/release()` 对称恢复。以前只锁 `ClipCursor` 不藏光标，平板指针和 PC 光标会同时可见。
- **过早穿回**：新增 `motion.entry_guard_px`（默认 160）。指针进入平板后必须先离开入口边至少 160px，才允许累计出口溢出；从入口边直接向上/下/左/右滑不会再立刻被误判成“穿回 PC”。设为 0 可关闭。
- 遮罩不再点击穿透（接管期 PC 点击本来就不应生效）；光标隐藏失败只记 warning，不阻断截获。

### 测试

- 308 passed, 3 skipped；新增光标隐藏/恢复计数平衡、重复 `show()` 幂等、进入保护阻止立即穿回等回归测试。

## [0.2.2] — 2026-11-03

### 修复

- 设备列表重复：`adb devices -l` 的畸形 mDNS 行（state 字段是串名碎片）不再进入列表；同一 serial 只保留一条。
- **鼠标无法穿透到平板**：`DesktopMap` 补上 `cursor_pos()` / `set_cursor_pos()`，Router 现在读取系统光标的绝对物理坐标，而不是把 Raw Input 的鼠标计数当像素累加。后者在开启指针加速时会迅速漂移，导致边缘判定落在错误位置、`arm.fail left_edge` 循环。
- 光标查询偶发失败时保持上一次绝对位置，不再退化为计数累加。
- 连接成功后顶栏/设备页状态胶囊未刷新、仍显示“未连接”的问题；底部状态栏现在提示从哪一侧边缘滑入平板。
- 键盘钩子看门狗把“用户只动了鼠标”误判为钩子失效并每 30 秒重装、刷屏日志的问题；改为调试日志，不再自动重装。

### 测试

- 305 passed, 3 skipped；新增 adb 畸形行去重、真实 `DesktopMap` 绝对光标外推 40px 进入 CAPTURED、光标查询失败不累加等回归测试。

## [0.2.1] — 2026-11-02

### 新增

- 白天/黑夜双主题：顶栏新增太阳/月亮切换按钮，切换后立即重绘 QSS、调色板、标题栏、画布、设备页与托盘，并持久化到 `ui.theme`；启动时读取配置应用。
- 亮色令牌（`LIGHT_COLORS`）覆盖窗口/卡片/边框/文字/强调色与状态色；`tokens.set_theme()` 就地更新派生表，QSS 仍使用同一份模板。
- 界面截图：`docs/screenshots/ui-light.png`。

### 修复

- 画布图元此前读取不存在的 `tokens.TOKENS`，主题切换后仍使用旧深色兜底；改为每次绘制读取当前 `tokens.COLORS`。
- Windows 标题栏固定深色：改为跟随当前主题设置 `DWMWA_USE_IMMERSIVE_DARK_MODE`。
- 配置 `ui.theme` 仅做类型校验；非法值现在回退 `dark` 并记录 issue。

### 已知限制

- 亮色模式已通过原生窗口截图与 offscreen 测试验证；真机连接/边缘穿越/键盘交互仍待平板重新连接后复验。

## [0.2.0] — 2026-11-02

### 新增

- 全新 GUI 视觉：深色分层主题、靛蓝渐变品牌标识、84px 左侧导航栏（设备/布局/设置/日志四页）、64px 顶栏状态胶囊与 QPainter 线性图标，替换旧版文字/emoji 按钮。
- 设备管理页：扫描并列出设备（型号、序列号、USB/无线、授权/离线状态）、刷新、连接/断开、连接后展示真实设备事实；扫描与连接均在后台线程执行，不阻塞界面。
- Router 新增 `connect_device(serial)` / `disconnect_device()` 与用户主动断开挂起标志；断开后 supervisor 不再自动重连，重新连接由用户显式触发。
- 未连接门控：连接前画布显示“未连接设备 / 连接后显示实际尺寸”，设备详情的分辨率/方向全部为“—”；连接后才按设备上报的真实 facts 显示，不再假设 3200×2136。
- 界面截图：`docs/screenshots/ui-devices.png`、`docs/screenshots/ui-layout.png`。

### 修复

- 设备详情“断开连接”与“连接此设备”按钮的禁用态样式缺失，未连接时看起来仍可点击。
- 顶栏设备名改为型号优先、序列号作为 tooltip，减少长序列号对标题栏的挤压。
- `open_settings` 仍引用已删除的旧分割器布局；改为切到设置页并聚焦。

### 已知限制

- 设备连接/断开与画布门控已通过 offscreen 与原生窗口截图验证；真机交互（点击连接、边缘穿越、键盘转发）待平板重新连接后复验。

## [0.1.0] — 2026-11-02

### 新增

- 平板连接层：adb 枚举/推送/forward、scrcpy-server 5.0.1 headless 启动、1 字节握手（实测修正，原设计记 4 字节）、UHID 鼠标/键盘注册与销毁、幽灵进程清理、指针速度记录/归零/还原、断线重连。
- 相对指针估计器：残差累加、±127 截断、边界夹紧、`warp_to` 批量定位、边缘命中判定。
