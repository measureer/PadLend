/** 浏览器演示/测试用的内存后端，实现与 Tauri 后端完全相同的契约。
 *
 * 作用：无需 Rust 工具链、无需真实平板即可在浏览器里验证全部页面与交互；
 * 单元测试也用它作为确定性的事件源。生产路径走 client.ts 的 TauriBackend。
 *
 * 注意：演示后端的事件面比真实引擎小——不发 ready / clipboard / orientation /
 * diagnostics:progress 等外壳事件，模拟里看到的推送只覆盖核心子集。
 */

import type {
  Bootstrap,
  Config,
  DeviceFacts,
  DeviceItem,
  LogEntry,
  Metrics,
  Placement,
  PlacementCfg,
} from './types';
import { APP_VERSION } from '../lib/version';
import { clampScale, SCALE_DEFAULT } from '../lib/geometry';
import { defaultConfig } from '../lib/defaults';

export type EventHandler = (payload: unknown) => void;

/** 演示模式额外填充的「上次连接的设备」；默认配置本身 known/macs 是空的。 */
function demoConfig(): Config {
  const config = defaultConfig();
  return {
    ...config,
    device: {
      ...config.device,
      known: ['192.168.1.23:5555'],
      macs: { '192.168.1.23:5555': 'a4:ef:39:1c:22:08' },
    },
  };
}

const DESKTOP = {
  monitors: [
    {
      handle: 1,
      device: '\\\\.\\DISPLAY1',
      name: 'DISPLAY1',
      rect: { left: 0, top: 0, right: 2560, bottom: 1600, width: 2560, height: 1600 },
      dpi: 144,
      scale: 1.5,
      primary: true,
    },
    {
      handle: 2,
      device: '\\\\.\\DISPLAY2',
      name: 'DISPLAY2',
      rect: { left: 2560, top: 0, right: 4480, bottom: 1080, width: 1920, height: 1080 },
      dpi: 96,
      scale: 1,
      primary: false,
    },
  ],
  // 只列真正的外轮廓段（内部接缝不参与吸附），与 DesktopMap.exterior_segments() 语义一致。
  segments: [
    { monitorHandle: 1, edge: 'left' as const, spanStart: 0, spanEnd: 1600, length: 1600 },
    { monitorHandle: 1, edge: 'right' as const, spanStart: 1080, spanEnd: 1600, length: 520 },
    { monitorHandle: 1, edge: 'top' as const, spanStart: 0, spanEnd: 2560, length: 2560 },
    { monitorHandle: 1, edge: 'bottom' as const, spanStart: 0, spanEnd: 2560, length: 2560 },
    { monitorHandle: 2, edge: 'right' as const, spanStart: 0, spanEnd: 1080, length: 1080 },
    { monitorHandle: 2, edge: 'top' as const, spanStart: 2560, spanEnd: 4480, length: 1920 },
    { monitorHandle: 2, edge: 'bottom' as const, spanStart: 2560, spanEnd: 4480, length: 1920 },
  ],
  boundingBox: { left: 0, top: 0, right: 4480, bottom: 1600, width: 4480, height: 1600 },
};

/** 画布 Placement → config 里的存档格式（对应引擎 apply_placement_to_config）。 */
function placementToConfig(placement: Placement): PlacementCfg {
  const monitor = DESKTOP.monitors.find((item) => item.handle === placement.monitorHandle);
  return {
    monitor: monitor?.device ?? '',
    edge: placement.edge,
    span_start: placement.spanStart,
    span_end: placement.spanEnd,
    offset: placement.offset,
    scale: placement.scale ?? SCALE_DEFAULT,
    corner_priority: placement.cornerPriority ?? '',
  };
}

/**
 * 引擎里的 config.placement 是「全局摆位」：monitor 存接口名（空 = 主屏），
 * span 是段坐标。删除某方向的自定义布局后要回退到它，这里换算成画布用的 Placement。
 */
function placementFromConfig(cfg: Config['placement']): Placement | null {
  const monitor =
    DESKTOP.monitors.find((item) => Boolean(cfg.monitor) && (item.device === cfg.monitor || item.name === cfg.monitor)) ??
    DESKTOP.monitors.find((item) => item.primary) ??
    DESKTOP.monitors[0];
  if (!monitor) return null;
  const edge = (['left', 'right', 'top', 'bottom'] as const).find((value) => value === cfg.edge) ?? 'right';
  const segments = DESKTOP.segments.filter((item) => item.monitorHandle === monitor.handle);
  const segment = segments.find((item) => item.edge === edge) ?? segments[0];
  if (!segment) return null;
  const corner = (['left', 'right', 'top', 'bottom'] as const).find((value) => value === cfg.corner_priority) ?? null;
  return {
    monitorHandle: segment.monitorHandle,
    edge: segment.edge,
    spanStart: segment.spanStart,
    spanEnd: segment.spanEnd,
    length: segment.length,
    offset: Math.min(1, Math.max(0, cfg.offset)),
    scale: clampScale(cfg.scale ?? SCALE_DEFAULT),
    cornerPriority: corner,
  };
}

const FACTS: DeviceFacts = {
  serial: 'R58M3C0ABCDE',
  model: 'HONOR MagicPad 3',
  width: 3200,
  height: 2136,
  orientation: 'landscape',
  xscale: 1.0,
  pointerSpeed: -3,
  hardwareSerial: 'R58M3C0ABCDE',
};

const INITIAL_DEVICES: DeviceItem[] = [
  {
    serial: 'R58M3C0ABCDE',
    id: 'hw:r58m3c0abcde',
    state: 'device',
    model: 'HONOR MagicPad 3',
    transport: 'USB',
    online: true,
    remembered: false,
    located: '',
    locatedDetail: '',
    lastSeen: '2026-11-13T08:00:00+00:00',
  },
  {
    serial: '192.168.1.23:5555',
    id: 'hw:hw-magicpad-3',
    state: 'offline',
    model: '上次连接的设备',
    transport: '无线',
    online: false,
    remembered: true,
    located: 'offline',
    locatedDetail: '上次连接，当前未接入',
    lastSeen: '2026-11-12T09:30:00+00:00',
  },
];

function stamp(): string {
  const now = new Date();
  return (
    now.toTimeString().slice(0, 8) + '.' + String(now.getMilliseconds()).padStart(3, '0')
  );
}

const delay = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

export class MockBackend {
  readonly isMock = true;
  private listeners = new Map<string, Set<EventHandler>>();
  private config = demoConfig();
  private devices = INITIAL_DEVICES.map((d) => ({ ...d }));
  private facts: DeviceFacts | null = null;
  private state = 'idle';
  private metrics: Metrics = {
    raw_hz: 126.4,
    send_hz: 125.8,
    backlog: 0,
    drop_pct: 0.02,
    cpu_pct: 1.8,
    mem_mb: 86.4,
    rtt_ms: 4.2,
    p50_ms: 3.1,
    p95_ms: 7.9,
  };
  private logs: LogEntry[] = [];
  private placement: Placement = {
    monitorHandle: 2,
    edge: 'right',
    spanStart: 0,
    spanEnd: 1080,
    length: 1080,
    offset: 0.5,
    scale: 1.0,
    cornerPriority: 'right',
  };
  private diagnosticsText = '';
  private timer: ReturnType<typeof setInterval> | null = null;

  constructor() {
    this.pushLog('APP', `PadLend ${APP_VERSION} 业务服务已就绪（演示模式）`);
    this.pushLog('DEVICE', '扫描设备：1 台设备');
    this.pushLog('STATE', 'idle → idle（启动）');
  }

  startTimers(): void {
    if (this.timer) return;
    this.timer = setInterval(() => {
      this.metrics = {
        ...this.metrics,
        raw_hz: 124 + Math.random() * 6,
        send_hz: 123 + Math.random() * 6,
        cpu_pct: 1 + Math.random() * 2.5,
        rtt_ms: 3 + Math.random() * 3,
      };
      this.emit('metrics', this.metrics);
    }, 2000);
  }

  /** 最后一个订阅者离开时停表：没有窗口监听时真实后端不会继续算指标。 */
  private stopTimers(): void {
    if (!this.timer) return;
    clearInterval(this.timer);
    this.timer = null;
  }

  private hasListeners(): boolean {
    for (const handlers of this.listeners.values()) {
      if (handlers.size > 0) return true;
    }
    return false;
  }

  /** 指针校准的模拟状态（只有 mock 用）。 */
  private calib = { active: false, countsX: 0, countsY: 0 };

  /** 演示连接被 devices.cancel 中止的标记（只有 mock 用）。 */
  private connectAborted = false;

  /** 交还控制权 / 急停 / 断开时引擎会把 calib_active 置 false（router.rs begin_return），计数保留。 */
  private endCalibration(): void {
    this.calib.active = false;
  }

  private calibReading() {
    const height = this.facts?.height ?? 2136;
    const counts = Math.abs(this.calib.countsY);
    return {
      active: this.calib.active,
      captured: this.state === 'captured',
      countsX: this.calib.countsX,
      countsY: this.calib.countsY,
      width: this.facts?.width ?? 3200,
      height,
      pxPerCount: counts > 0 ? Math.round((height / counts) * 1000) / 1000 : 0,
    };
  }

  on(event: string, handler: EventHandler): () => void {
    if (!this.listeners.has(event)) this.listeners.set(event, new Set());
    this.listeners.get(event)!.add(handler);
    this.startTimers();
    return () => {
      this.listeners.get(event)?.delete(handler);
      // 窗口销毁后所有订阅都会退订；没有订阅者就停掉演示时钟，别让定时器泄漏。
      if (!this.hasListeners()) this.stopTimers();
    };
  }

  private emit(event: string, payload: unknown): void {
    for (const handler of this.listeners.get(event) ?? []) {
      Promise.resolve().then(() => handler(payload));
    }
  }

  private pushLog(event: string, message: string): LogEntry {
    const entry = { timestamp: stamp(), event, message };
    this.logs.push(entry);
    if (this.logs.length > 2000) this.logs.splice(0, this.logs.length - 2000);
    this.emit('log', entry);
    return entry;
  }

  private setState(next: string, reason: string): void {
    const old = this.state;
    this.state = next;
    this.emit('state', { old, new: next, reason });
    this.pushLog('STATE', `${old} → ${next}（${reason}）`);
  }

  private snapshot(): Bootstrap {
    return {
      version: APP_VERSION,
      config: this.config,
      configIssues: [],
      configPath: '%APPDATA%\\PadLend\\config.yaml',
      firstRun: false,
      simulated: true,
      theme: this.config.ui.theme,
      state: this.state,
      connected: this.facts !== null,
      facts: this.facts,
      metrics: this.metrics,
      desktop: DESKTOP,
      placement: this.placement,
      devices: this.devices,
      logs: this.logs.slice(-200),
    };
  }

  async call<T = unknown>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    await delay(method.startsWith('devices.connect') ? 420 : 90 + Math.random() * 80);
    let result: unknown;
    switch (method) {
      case 'app.bootstrap':
        result = this.snapshot();
        break;
      case 'config.save': {
        const patch = (params.patch ?? {}) as Partial<Config>;
        this.config = {
          ...this.config,
          ...patch,
          motion: { ...this.config.motion, ...(patch.motion ?? {}) },
          keyboard: { ...this.config.keyboard, ...(patch.keyboard ?? {}) },
          hotkeys: { ...this.config.hotkeys, ...(patch.hotkeys ?? {}) },
          ui: { ...this.config.ui, ...(patch.ui ?? {}) },
          misc: { ...this.config.misc, ...(patch.misc ?? {}) },
          device: { ...this.config.device, ...(patch.device ?? {}) },
        };
        this.emit('config', { config: this.config, issues: [] });
        this.pushLog('CONFIG', '配置已保存：%APPDATA%\\PadLend\\config.yaml');
        result = { config: this.config, issues: [], path: '%APPDATA%\\PadLend\\config.yaml' };
        break;
      }
      case 'devices.scan':
        this.emit('devices', { devices: this.devices, error: '' });
        this.pushLog('DEVICE', '扫描设备：1 台设备');
        result = { devices: this.devices, hint: '1 台设备', error: '' };
        break;
      case 'devices.locate':
        result = { located: {} };
        break;
      case 'devices.connect': {
        this.setState('connecting', 'device.connect');
        this.connectAborted = false;
        await delay(500);
        // 等待期间被 devices.cancel 中止就直接返回，别把演示状态机假装连上。
        if (this.connectAborted) {
          // 引擎对「等待期间被取消」返回 cancelled:true，前端据此区分主动取消与失败。
          result = { ok: false, cancelled: true, message: '连接已取消' };
          break;
        }
        this.facts = { ...FACTS };
        this.setState('idle', 'tablet.connect');
        this.emit('facts', this.facts);
        this.pushLog('DEVICE', `已连接 ${this.facts.serial}`);
        result = { ok: true, message: '' };
        break;
      }
      case 'devices.disconnect':
        this.endCalibration();
        this.facts = null;
        this.setState('idle', 'device.disconnect');
        this.emit('facts', null);
        this.pushLog('DEVICE', '已断开');
        result = { ok: true };
        break;
      case 'devices.cancel':
        // 与引擎一致：中止进行中的连接；不在连接中就是无害空操作。
        // busy.connect 由前端 connectDevice 自己的 finally 收尾，这里只管模拟状态机。
        if (this.state === 'connecting') {
          this.connectAborted = true;
          this.setState('', 'device.cancel');
        }
        result = { ok: true };
        break;
      case 'devices.add': {
        const address = String(params.address ?? '');
        this.devices = [
          ...this.devices,
          { serial: address, id: 'ep:' + address.toLowerCase(), state: 'device', model: '无线平板', transport: '无线', online: true, remembered: false, located: '', locatedDetail: '', lastSeen: '2026-11-13T00:00:00+00:00' },
        ];
        this.emit('devices', { devices: this.devices, error: '' });
        result = { ok: true, message: '' };
        break;
      }
      case 'devices.remove': {
        const serial = String(params.serial ?? '').trim();
        if (!serial) {
          // 引擎对空 serial 直接返回 { ok: false }，不删任何记录。
          result = { ok: false };
          break;
        }
        const current = this.config.device.serial;
        const online = this.devices.find((d) => d.serial === serial)?.online === true;
        const wasActive =
          this.facts !== null &&
          (this.facts.serial.toLowerCase() === serial.toLowerCase() ||
            this.facts.hardwareSerial.toLowerCase() === serial.toLowerCase());
        this.devices = this.devices.filter((d) => d.serial !== serial);
        if (wasActive) {
          // 与 api.rs 一致：在线设备先断开，会话与事实立刻清掉。
          this.facts = null;
          this.endCalibration();
          this.emit('facts', null);
          this.setState('idle', 'device.remove');
          this.pushLog('DEVICE', `已断开在线设备 ${serial}`);
        }
        if (wasActive || online || current === serial) {
          // 删掉的若是当前设备，把 device.serial 换成剩余设备第一台（没有就清空）。
          this.config = {
            ...this.config,
            device: { ...this.config.device, serial: this.devices[0]?.serial ?? '' },
          };
        }
        // 引擎删记录后总会 save_config 并下发 config（即使 device.serial 没变）。
        this.emit('devices', { devices: this.devices, error: '' });
        this.emit('config', { config: this.config, issues: [] });
        this.pushLog('DEVICE', `已从列表移除 ${serial}`);
        result = { ok: true, config: this.config };
        break;
      }
      case 'layout.desktop':
        result = { ...DESKTOP, placement: this.placement, tablet: this.facts };
        break;
      case 'layout.initial':
        result = { placement: this.placement };
        break;
      case 'layout.save': {
        // 与引擎新增的契约一致：remove:true 表示删除该设备该方向的布局档并回退全局摆位。
        if (params.remove === true) {
          const identity = String(params.identity ?? '');
          const orientation = String(params.orientation ?? '');
          // 引擎 layout_remove 在没有 identity（未连接设备、也没有当前布局）时直接报错。
          if (!identity) throw new Error('没有可删除的布局：请先连接平板或指定设备');
          const bucketOrientation = orientation === 'landscape' || orientation === 'portrait' ? orientation : '';
          const devices = { ...this.config.layouts.devices };
          const removed = Boolean(bucketOrientation && devices[identity]?.[bucketOrientation]);
          if (removed && bucketOrientation) {
            const bucket = { ...devices[identity] };
            delete bucket[bucketOrientation];
            if (Object.keys(bucket).length) devices[identity] = bucket;
            else delete devices[identity];
            this.config = { ...this.config, layouts: { devices } };
            this.placement = placementFromConfig(this.config.placement) ?? this.placement;
          }
          this.emit('placement', { placement: this.placement, dirty: false, reason: 'removed' });
          this.emit('config', { config: this.config, issues: [] });
          this.pushLog('PLACE', removed ? '布局已移除：回退全局摆位' : '布局未变：当前方向没有自定义布局');
          result = { ok: true, removed, config: this.config, placement: this.placement };
          break;
        }
        this.placement = params.placement as Placement;
        // 与引擎一致：identity + orientation 都明确时写入该设备该方向的存档，
        // 没设备时只更新全局 placement（删除存档的前提是它真的存在）。
        const identity = String(params.identity ?? '');
        const orientation = String(params.orientation ?? '');
        const devices = { ...this.config.layouts.devices };
        if (identity && (orientation === 'landscape' || orientation === 'portrait')) {
          devices[identity] = { ...devices[identity], [orientation]: placementToConfig(this.placement) };
        }
        const saved = placementToConfig(this.placement);
        this.config = {
          ...this.config,
          layouts: { devices },
          placement: {
            ...this.config.placement,
            edge: saved.edge,
            span_start: saved.span_start,
            span_end: saved.span_end,
            offset: saved.offset,
            scale: saved.scale,
            corner_priority: saved.corner_priority,
          },
        };
        this.emit('placement', { placement: this.placement, dirty: false, reason: 'saved' });
        this.emit('config', { config: this.config, issues: [] });
        this.pushLog('PLACE', `布局已保存：吸附 ${this.placement.edge} offset=${this.placement.offset.toFixed(2)}`);
        result = { config: this.config, placement: this.placement };
        break;
      }
      case 'engine.toggle':
        // 交还控制权时结束校准（engine 的 begin_return 会置 calib_active=false，计数保留）。
        if (this.state === 'captured') this.endCalibration();
        this.setState(this.state === 'captured' ? 'idle' : 'captured', 'manual.toggle');
        this.pushLog('MANUAL', '手动接管 / 交还');
        result = { ok: true };
        break;
      case 'engine.panic':
        this.endCalibration();
        this.setState('idle', 'panic');
        this.pushLog('PANIC', '急停：已释放遮罩与输入');
        result = { ok: true };
        break;
      case 'engine.reconnect':
        this.pushLog('RECONNECT', '重新同步指针');
        result = { ok: true };
        break;
      case 'engine.inject_clipboard':
        result = { ok: Boolean(params.text) };
        break;
      case 'pointer.calibrate_begin':
        this.calib = { active: true, countsX: 0, countsY: 0 };
        this.setState('captured', 'manual.calibrate');
        result = this.calibReading();
        break;
      case 'pointer.calibrate_state':
        if (this.calib.active) this.calib.countsY += 688;
        result = this.calibReading();
        break;
      case 'pointer.calibrate_end':
        this.calib.active = false;
        result = this.calibReading();
        break;
      case 'diagnostics.run': {
        // 与 diagnostics.rs 的 summary 对齐：概要固定六行；device.serial 恒为打码值。
        const primary = this.devices.find((d) => d.online);
        const connected = Boolean(primary);
        const deviceState = primary?.state ?? '';
        const summary = [
          `设备：${primary ? `${primary.serial}（${deviceState}）` : '未检测到设备'}`,
          `XScale：${connected && this.facts ? this.facts.xscale.toFixed(1) : '未读取到'}`,
          `pointer_speed：${connected && this.facts ? String(this.facts.pointerSpeed) : '未设置'}`,
          `UHID 组：${connected ? '有' : '无'}`,
          `UHID 可打开：${connected ? '是' : '否'}`,
          'server jar：已就绪',
        ];
        // 没有在线设备时引擎的 adb 步骤以非零码结束，errors 里能看到原因；
        // 有设备且各步成功时 errors 为空。
        const errors = connected ? [] : ['adb devices -l 失败（exit 1）：未检测到设备'];
        const serial = connected ? '<serial>' : '';
        this.diagnosticsText = [
          `PadLend ${APP_VERSION} 诊断报告`,
          '（设备序列号、IP/MAC、用户名与用户目录路径已自动打码）',
          '',
          '== 概要 ==',
          `设备：${connected ? `${serial}（${deviceState}）` : '未检测到设备'}`,
          summary[1],
          summary[2],
          summary[3],
          summary[4],
          summary[5],
          '',
          '== adb devices -l ==',
          connected ? `${serial}\tdevice usb:1-1 product:p3 model:PadLend_Demo` : '（空）',
        ].join('\n');
        result = {
          text: this.diagnosticsText,
          summary,
          errors,
          device: { serial, state: connected ? deviceState : '' },
          collectedAt: new Date().toISOString(),
        };
        break;
      }
      case 'diagnostics.export':
        result = { path: 'C:\\Users\\<user>\\Desktop\\padlend-diagnostics-demo.zip' };
        break;
      case 'diagnostics.static':
        result = { text: `PadLend ${APP_VERSION} · Windows · jar 已就绪（未运行 adb 采集）` };
        break;
      case 'system.paths':
        result = {
          configPath: 'C:\\Users\\<user>\\AppData\\Roaming\\PadLend\\config.yaml',
          logDir: 'C:\\Users\\<user>\\AppData\\Local\\PadLend',
          noticesPath: 'C:\\Program Files\\PadLend\\THIRD_PARTY_NOTICES.md',
          version: APP_VERSION,
          license: 'Apache-2.0',
          appName: 'PadLend',
        };
        break;
      case 'wizard.check': {
        const step = Number(params.step ?? 0);
        const texts = [
          '已连接：R58M3C0ABCDE；USB 调试已开启。',
          'uhid 组：有\n/dev/uhid 可打开：是\n相对鼠标注入可用。',
          '一切就绪，回到主窗口开始使用。',
        ];
        result = { ok: true, text: texts[step] ?? texts[2] };
        break;
      }
      case 'logs.recent':
        result = { logs: this.logs.slice(-Number(params.limit ?? 200)) };
        break;
      case 'app.shutdown':
        result = { ok: true };
        break;
      default:
        throw new Error(`演示后端未实现方法：${method}`);
    }
    return result as T;
  }

  async clipboardRead(): Promise<string> {
    try {
      return await navigator.clipboard.readText();
    } catch {
      return '';
    }
  }

  async clipboardWrite(text: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      const area = document.createElement('textarea');
      area.value = text;
      document.body.appendChild(area);
      area.select();
      document.execCommand('copy');
      area.remove();
    }
  }

  // 浏览器预览里窗口控制/托盘是空操作，接口保持一致。
  async windowMinimize(): Promise<void> {}
  async windowToggleMaximize(): Promise<void> {}
  async windowClose(): Promise<void> {}
  async openPath(): Promise<void> {}
  async openUrl(): Promise<void> {}
  async checkUpdate(): Promise<{ tag: string; release: unknown }> {
    // 浏览器预览：假装 GitHub 上最新就是当前版本，避免走真网络。
    return { tag: `v${APP_VERSION}`, release: null };
  }
  async setCloseToTray(): Promise<void> {}
  async setTrayState(): Promise<void> {}
  async shutdown(): Promise<void> {}
}
