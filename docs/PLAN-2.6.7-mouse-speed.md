# PadLend 鼠标速度与入口落点：逻辑梳理与 2.6.7 修复方案

> 状态：**方案（未实施）**。日期：2026-12-07。基线：2.6.6。作者：lead。
> 目标：解决（1）快速移动时平板指针偏快、两设备加速度不一致；（2）从 Windows 穿回平板时指针沿入口边快速冲刺。
> 结论先行：问题一根因是 **R（1 计数=多少平板像素）随报文速度变化**，而引擎只有一个固定 gain；问题二根因是 **入口点绝对映射 + UHID 只能相对移动**，当前用 7 计数/条搬运，2100px 要 55 条 ≈110ms，峰值 1.9 万 px/s。方案见第 5 节（W1/W2/W3）。

---

## 0. 摘要

| 问题 | 根因 | 修法 |
|---|---|---|
| 慢速正常、快速偏快；两设备加速度不一致 | 平板侧 R 随报文速度从 ~0.7 变到 ~6；引擎只有一个 `gain`（用户 0.75） | W2：用真值标定 R(q) 曲线，转发时按当前速度反解计数，做到「不管多快都 1:1」 |
| 从平板左上回到 PC、再从 PC 右下回到平板，指针先沿上边沿冲到右上再向下 | 入口点按 PC 坐标**绝对映射**，UHID 只能**相对**移动，引擎必须把指针「搬」过去；7 计数/条 × 2ms，55 条报文 | W1：X/Y 改 16 位相对轴，搬运压到 1–3 条（≤10ms）；入口后 40ms 静默，避免速度估计被加热 |
| 入口那一下特别快 | W1 的搬运串正好落在 Android 加速区（R≈5.5–6.4），且紧接的手动位移继承热状态 | W1 冷却 + W2 补偿 |

---

## 1. 单位与符号

| 符号 | 含义 | 出处 |
|---|---|---|
| u | Raw Input 计数（mickey，设备单位，不是像素） | `MouseEvent.dx/dy` |
| c | 发给平板的 HID 计数 | `tablet::uhid::mouse_report` |
| q | 平板 InputReader 看到的速度 = c/Δt（计数/秒） | Android `CursorInputMapper` |
| R(q) | 1 计数对应的平板逻辑像素（随 q 变化） | 实测，PITFALLS 37/41 |
| gain | 用户「速度」倍率（motion.gain，滑块 25–300%） | `configSchema.ts:65` |
| Δt | 报文间隔：路由帧 1/report_hz（250Hz→4ms），发送节奏 2ms | constants.rs / session.rs |

关键关系：

```
平板位移 = c × R(q)，  q = c / Δt
```

`px_per_count`（motion.px_per_count）只参与**模型**推算，不影响实际发送速度。

---

## 2. 全链路

### 2.1 采集

- Windows Raw Input（`WM_INPUT`）给 `dx/dy/wheel/buttons`，单位是设备计数。
- **Windows 的指针速度/加速曲线完全不参与**：PadLend 拿的是 Raw Input，不是光标像素。

### 2.2 换算（router.rs）

`handle_captured`（router.rs:3625）→ `CursorEstimator::feed`（router.rs:927）：

```
residual += dx * gain
counts   = trunc(residual); residual -= counts
x       += counts * scale        // scale = px_per_count
clamp 到 [0,W-1]/[0,H-1]
返回 counts
```

- 只有 `counts` 会发往平板；模型用 `px_per_count` 猜位置，用于贴边/出口判断。
- 用户当前：gain=0.75、px_per_count=1.0。

### 2.3 排队与发送

| 环节 | 限制 | 位置 |
|---|---|---|
| `queue_mouse` | 合并同按键、无滚轮、不超 HID_CLAMP 的连续位移 | router.rs:4084 |
| `drain` | 每帧 ≤4 条；非 burst 移动 ≤2 条 | router.rs:4143 |
| `sender_frame` | 每帧 1 条批次 | router.rs:4711 |
| session flusher | MAX_BATCH=1 + SEND_PACE_S=2ms → **≤500 条/秒** | session.rs:3194 / constants.rs:468 |

### 2.4 平板侧

```
TCP → scrcpy server → /dev/uhid → hid-generic → evdev
  → InputReader CursorInputMapper
  → PointerVelocityControl（按速度分档 ×1.0 ~ ×2.6）
  → PointerController（绝对位置、夹屏、画光标）
```

接管期间 PadLend 把 `pointer_speed` 强制设为 0（session.rs:2542），但 VelocityControl 仍在（实测 R 仍随速度变）。

### 2.5 真值闭环

- `dumpsys input` 的 `CursorStatesByDisplay` / hoveringPointers → 面板坐标 → `panel_to_logical` → `session.pointer_truth`（session.rs:1708），新鲜度 8s（constants.rs:489）。
- 空闲 5s、接管 60s 轮询；空闲期 `sync_pointer_truth` 每 0.25s 把真值搬进模型（router.rs:4188）。
- 用途：入口起点、入口纠偏（EntryFix）、出口确认（ExitGate）、warp_ratio 学习。

### 2.6 入口时序（PC → 平板）

1. ARMING：压线累计 ≥ARM_PX=10（或 80ms 内 ≥12）→ `enter_captured`（router.rs:3170）。
2. 入口点：`tablet_entry_point`（geometry.rs:742）把 PC 光标沿边坐标按 `ratio = 足迹/设备` **绝对映射**；法线轴固定在边上（平板在显示器下方 → 顶边 y=0）。
3. 起点：真值新鲜（8s）→ `sync_to`；否则模型已 synced → 用模型；否则 `resync_along_reports`（127 计数/条、约 2 倍轴长）。
4. 搬运：`warp_to_calibrated`（router.rs:985）：
   - `effective_scale = px_per_count × warp_gain`
   - `warp_gain = warp_ratio / px_per_count`（没测到用 1.5）
   - 每条 ≤7 计数（WARP_STEP_LIMIT），最后把模型直接设成目标
5. 贴边：`edge_settle_delta` 补 1 计数 + `pin_to_edge_reports` 4 条 ×7 计数朝外。
6. 队列：burst 标记，每帧 ≤4 条，2ms/条 → **55 条 ≈ 110ms**。
7. EntryFix（router.rs:4229/4507）：队列排空 + 静置 0.25s 后读真值，残差 >8px 才按 60ms/条纠（≤8 条、3s 窗口）；用户一动就取消（trusted 立即、untrusted 0.3s 宽限），残差不再修。

### 2.7 出口时序（平板 → PC）

- 模型到边且 `overflow ≥ exit_overflow_px`（用户 52）→ `start_exit_gate`：暂停转发位移，队列排空静置 0.12s，读覆盖最后一条位移的真值；
- 真值在入口边 ±2px 内 → `begin_return`（把 PC 光标放到映射点）；否则 `sync_to(真值)` + 补发攒的位移继续；
- 0.45s 无真值回退模型。

---

## 3. 问题一：速度不一致

### 3.1 实测 R(q)

| 设备 | 报文形态 | q（计数/秒） | R（px/计数） |
|---|---|---|---|
| CGA-W00 | 7 计数/条，间隔 25–60ms | ~120–280 | 2.68（线性） |
| CGA-W00 | 7 计数/条，每帧 4 条连发 | ~3500 | 4.8–7.0（放大 1.8–2.6×） |
| LIO-AN00 | 1 计数/包 | 低速 | 0.71 |
| LIO-AN00 | 2 计数/包 | 中速 | 1.12 |
| LIO-AN00 | ≥3 计数/包 | 高速 | 1.5（饱和） |

warp_ratio 落盘 **5.4556**（另一台 6.4329），正是 burst 节奏下的 R，约为线性值的 2 倍。

### 3.2 为什么一个 gain 不够

```
平板位移/PC 位移 = gain × R(q)
```

- 慢速：q 小 → R≈0.7–1.2 → 0.75×R ≈ 0.6–0.9（用户觉得刚好，说明他把 gain 调到了这个区间）
- 快速：q 大 → R≈4.8–7.0 → 0.75×R ≈ 3.6–5.3（这就是「快得像飞」）
- 同一个 gain 不可能同时在两端都等于 1。

### 3.3 入口为什么最严重

- 入口 warp 恰好用 **7 计数/条、每帧 4 条**——正是放大区；
- 搬运的 55 条报文让速度估计长时间处在高位；
- 用户穿屏时的第一段位移紧接着搬运，继承了热状态 → 「刚进去那一下」被放大。

---

## 4. 问题二：入口沿边冲刺

### 4.1 机理

- 入口点按 **PC 光标位置绝对映射**（geometry.rs:742，ratio=足迹/设备）；
- UHID 是**相对**鼠标，指针不能瞬移，只能被一串报文搬过去；
- 从平板左上（真值 x≈0）出发、从 PC 右下进来（目标 x≈2100）→ 必须沿顶边搬 2100px。

### 4.2 数值推导

```
counts = 2100 / (px_per_count × warp_gain)
       = 2100 / (1.0 × 5.4556) ≈ 385 计数
packets = ceil(385 / 7) = 55 条
耗时     = 55 × 2ms（发送节奏）≈ 110ms
峰值     = 2100px / 0.11s ≈ 1.9 万 px/s
```

### 4.3 为什么它会放大后续位移

- 这 110ms 里平板收到 7 计数/2ms 的连续串，q≈3500；
- Android 的速度估计窗口被这串报文加热；
- 紧随其后的手动位移按热状态结算 → 用户感觉「进去就快」。

---

## 5. 方案

### 5.1 总览

| 工作包 | 内容 | 解决 | 工作量 |
|---|---|---|---|
| **W1** | 16 位相对轴 + 入口瞬移 + 40ms 冷却 | 问题二（冲刺、入口尖峰） | 1.5 天 |
| **W2** | R(q) 曲线标定 + 转发时反解计数 + 模型同步 | 问题一（快甩偏快、加速度不一致） | 4–6 天 |
| **W3** | Windows 倍率跟随、诊断指标、兼容收尾 | 手感对齐 / 可观测性 | 1 天 |
| **W0** | 可行性验证（16 位是否被接受、单包落点误差、绝对轴 UHID 是否可行） | 降低 W1 风险 | 0.5 天 |

交付节奏：**2.6.7 = W0+W1**（先让用户验证冲刺消失）→ **2.6.8 = W2+W3**。

### 5.2 W1：让「搬运」变成一帧

**改动点**

1. `tablet/uhid.rs` 描述符：X/Y 从 8 位改为 **16 位相对轴**（logical -32768..32767，size 16），wheel 保持 8 位；鼠标报告 4→6 字节（buttons, dx:2, dy:2, wheel）。
2. `mouse_report` 与 `MOUSE_REPORT_SIZE` 同步；`HID_CLAMP` 仍用于普通移动（保持 ≤127），warp 路径允许到 ±32767。
3. `warp_to_calibrated`：总计数不变，输出改成 **1–3 条**（约 20%/40%/40%），不再按 7 计数拆 55 条。
4. 入口冷却：warp 入队后置 `entry_settle_until = now + 0.04`；`handle_captured` 在冷却期内照常算 counts、照常更新模型，但把报文打上 `held` 标记；`drain` 在到期前不取 held 报文，到期后按正常节奏释放（不合并成大包，避免二次尖峰）。
5. 入口对齐语义保留「绝对」（默认）；新增配置 `motion.entry_align = align | anchor`，`anchor` 时沿边轴不搬（第 4.6 节的备选方案）。

**为什么是 3 条而不是 1 条**：第一条报文时速度估计刚从静默恢复，倍率偏低；第二条起才进入饱和区。用 20/40/40 让第一条承担「预热误差」，后两条按饱和倍率走，落点误差由 EntryFix 收口（阈值 8px）。

**风险与回退**

- 若真机验证发现 Android 不接受 16 位相对轴（被截断/丢弃）：回退到「`motion.entry_align=anchor`（就地锚定）+ 8 位」，冲刺同样消失，代价是入口 x 不再对应 PC 光标。
- 若 3 条落点误差 >8px：退化为 2 条或 1 条 + EntryFix 上限放宽到 16px。

### 5.3 W2：R(q) 补偿

**目标**：平板位移 = PC 光标位移 × 用户倍率，与手速无关。

**数据结构**（`%APPDATA%/PadLend/motion_profile.json`）：

```json
{
  "version": 1,
  "devices": {
    "<serial>": {
      "warp_ratio": 5.4556,
      "curve": [[50, 1.1], [200, 2.6], [1000, 4.2], [3500, 5.5]],
      "source": "active|passive|mixed",
      "updated_at": 1796633616
    }
  }
}
```

**运行时求解**（每帧）：

```
acc = Σ dx * user_gain                  // 本帧应走的像素
dt  = 实际发包间隔（1/report_hz）
解 q：q * R(q) = acc / dt               // R 单调，log-q 线性插值，二分 8 次
counts = round(q * dt)
夹到 ±127（必要时拆 2 条），残差照旧
模型：x += counts * R(q)                 // 用真实 R 更新模型，而不是 px_per_count
```

**标定**

1. **主动标定**（设置页按钮「校准指针比例（约 4 秒）」）：
   - 读真值定位起点 → 依次用 4 档速度（目标 q ≈ 50 / 200 / 1000 / 3500）沿同一轴往返各一段 → 每段读真值算 R → 写曲线；
   - 期间平板指针会自己移动，弹窗提示勿操作；无真值设备直接禁用该按钮。
2. **被动学习**（可选，默认开）：每次 EntryFix / ExitGate / 空闲 sync 拿到两段真值时，用 `Δ真值/Δ计数` 生成一个样本，按平均 q 归桶，EMA 平滑；样本量上来后自动替换主动标定的点。
3. 没有曲线 → 退回现在的固定 gain，行为与 2.6.6 完全一致（可回滚）。

**模型同步**：`feed` 里的 `scale` 改为本次的 R(q)，模型位置与真实指针一致；`px_per_count` 退化为无曲线时的兜底。出口门控保留，作为最后保险。

**迁移**：检测到曲线时，把用户 gain 0.75 一次性归一到 1.0，并在设置页提示「已启用自动匹配，速度滑块现在是相对倍率」；用户可再调。

### 5.4 W3：收尾

- Windows 倍率跟随（可选）：读 `SPI_GETMOUSESPEED`，把 PC 侧倍率乘进 `user_gain`，让 PC 与平板手感一致；默认关，设置里给开关。
- 诊断：`rdebug` 输出每帧 `q / R(q) / counts`；设置页显示「当前等效倍率」。
- 兼容：`motion.wide_reports`、`motion.speed_curve`、`motion.entry_align` 三个配置项，默认值按验证结果定。

### 5.5 与出口逻辑的交互

- W1 只改入口搬运，不改出口；ExitGate 的超时/容差不变。
- W2 让模型更准，ExitGate 的真值确认从「主要手段」退化为「保险」，但保留（防丢包/漂移）。

---

## 6. 兼容与回滚

| 配置 | 默认 | 关闭后 |
|---|---|---|
| `motion.wide_reports` | 验证通过后 true | 回 8 位描述符，入口走 anchor 或旧搬运 |
| `motion.speed_curve` | auto（有曲线才用） | 回固定 gain，2.6.6 行为 |
| `motion.entry_align` | align | anchor（沿边轴不搬） |

---

## 7. 验收标准

1. **冲刺**：入口搬运 ≤3 条报文、≤10ms；肉眼看不到沿边移动（录像逐帧确认）。
2. **1:1**：慢速 300px → 平板 300px ±5%；快甩 800px → 平板 800px ±10%（同一设备、同一 gain）。
3. **入口尖峰**：穿屏后第一段 100px 手动位移 → 平板 100px ±10%。
4. **出口**：2.6.6 的出口行为不回归（真机 + 模拟测试）。
5. **无真值设备**：退回固定 gain，不崩、不卡。
6. 单元测试：描述符长度/16 位符号扩展、warp 包数、settle 保持、曲线插值单调性、残差。
7. `cargo test` + `npm test` 全绿。

---

## 8. 工作量

| 工作包 | 内容 | 人日 |
|---|---|---|
| W0 | 16 位可行性、单包落点、绝对轴 UHID spike | 0.5 |
| W1 | 描述符/报告/warp/settle/配置/测试 | 1.5 |
| W2 | 曲线标定 UI、被动学习、运行时求解、模型同步、测试 | 4–6 |
| W3 | Windows 倍率、诊断、文档 | 1 |
| 验证 | 真机 + 回归 | 1 |

---

## 9. 待确认

1. 入口语义：**align（默认，绝对落点）** 还是 **anchor（从哪出就从哪进）**？
2. 是否接受一次可见的主动标定（约 4 秒，指针自己动）？
3. 迁移方式：检测到曲线后是否把 gain 0.75 归一为 1.0？
4. 2.6.7 先只发 W1 让你验证冲刺，还是等 W2 一起发？
