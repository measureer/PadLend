import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { defaultConfig } from '../lib/defaults';
import { disconnectDevice, loadRecentLogs, noteTabletClipboard, refreshDevices, tickClipboardSync } from '../lib/actions';
import { connectEvents } from '../store/events';
import { useAppStore } from '../store/appStore';
import type { LogEntry } from '../api/types';

const mocks = vi.hoisted(() => ({
  call: vi.fn(),
  clipboardRead: vi.fn(),
  clipboardWrite: vi.fn(),
  on: vi.fn(),
}));

vi.mock('../api/client', () => ({
  backend: {
    call: mocks.call,
    clipboardRead: mocks.clipboardRead,
    clipboardWrite: mocks.clipboardWrite,
    on: mocks.on,
    isMock: false,
  },
  isTauri: false,
  RPC: {
    engineInjectClipboard: 'engine.injectClipboard',
    logsRecent: 'logs.recent',
    devicesScan: 'devices.scan',
    devicesDisconnect: 'devices.disconnect',
    devicesRemove: 'devices.remove',
  },
}));

function resetStore(): void {
  useAppStore.setState({
    config: defaultConfig(),
    state: '',
    facts: null,
    metrics: {},
    busy: {},
    logs: [],
    deviceError: '',
    scanHint: '',
    toasts: [],
    placement: null,
    layoutDirty: false,
    configBanner: null,
  });
}

function withClipboardSync(): void {
  const base = defaultConfig();
  useAppStore.setState({
    config: { ...base, misc: { ...base.misc, clipboard_sync: true } },
    state: 'captured',
  });
}

describe('B6-2 连接/断开不共用 busy 键', () => {
  beforeEach(() => {
    mocks.call.mockReset();
    resetStore();
  });

  it('断开只用 busy.disconnect，期间不点亮 busy.connect', async () => {
    let during: Record<string, boolean> = {};
    mocks.call.mockImplementation(async (rpc: string) => {
      if (rpc === 'devices.disconnect') {
        during = { ...useAppStore.getState().busy };
        return { ok: true };
      }
      if (rpc === 'devices.scan') return { devices: [], hint: '已扫描', error: '' };
      return {};
    });

    await disconnectDevice();

    expect(during.disconnect).toBe(true);
    expect(during.connect).toBeUndefined();
    const after = useAppStore.getState();
    expect(after.busy.disconnect).toBe(false);
    expect(after.busy.connect).toBeUndefined();
  });
});

describe('B6-8 service:disconnected 复位派生状态', () => {
  beforeEach(() => {
    mocks.on.mockReset();
    mocks.call.mockReset();
    resetStore();
  });

  it('清空 state/facts/metrics 与 busy，并提示原因', () => {
    const handlers = new Map<string, (payload: unknown) => void>();
    mocks.on.mockImplementation((name: string, callback: (payload: unknown) => void) => {
      handlers.set(name, callback);
      return () => undefined;
    });
    useAppStore.setState({
      state: 'captured',
      facts: {
        serial: 'S1', model: 'Pad', width: 3200, height: 2136, orientation: 'landscape',
        xscale: 1, pointerSpeed: -3, hardwareSerial: 'HW1',
      },
      metrics: { raw_hz: 120 },
      busy: { connect: true, scan: true },
    });

    const off = connectEvents();
    handlers.get('service:disconnected')?.(undefined);

    const state = useAppStore.getState();
    expect(state.state).toBe('');
    expect(state.facts).toBeNull();
    expect(state.metrics).toEqual({});
    expect(state.busy.connect).toBe(false);
    expect(state.busy.scan).toBe(false);
    expect(state.deviceError).toContain('业务服务已断开');
    expect(state.toasts[state.toasts.length - 1]).toMatchObject({ tone: 'err' });
    off();
  });
});

describe('B6-9 剪贴板不回写', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-01-01T00:00:00Z'));
    mocks.call.mockReset();
    mocks.clipboardRead.mockReset();
    mocks.clipboardWrite.mockReset();
    mocks.clipboardWrite.mockResolvedValue(undefined);
    mocks.call.mockResolvedValue({});
    resetStore();
    withClipboardSync();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('平板同步来的文本在 1s 抑制窗过期后仍不会被回灌平板', async () => {
    mocks.clipboardRead.mockResolvedValue('平板上的文本');
    await noteTabletClipboard('平板上的文本');
    expect(mocks.clipboardWrite).toHaveBeenCalledWith('平板上的文本');

    // 抑制窗（1s）已经过去，PC 剪贴板读到的还是同一段文本。
    vi.setSystemTime(new Date('2026-01-01T00:00:05Z'));
    await expect(tickClipboardSync()).resolves.toBe(false);
    expect(mocks.call).not.toHaveBeenCalledWith('engine.injectClipboard', expect.anything());
  });

  it('PC 剪贴板的新内容仍然注入平板', async () => {
    // 上一个用例把抑制窗设在了同一时刻，这里先越过它。
    vi.setSystemTime(new Date('2026-01-01T00:00:10Z'));
    mocks.clipboardRead.mockResolvedValue('PC 上复制的内容');
    await expect(tickClipboardSync()).resolves.toBe(true);
    expect(mocks.call).toHaveBeenCalledWith('engine.injectClipboard', { text: 'PC 上复制的内容' });
  });

  it('未接管时不读剪贴板（B6-15 的语义前提）', async () => {
    useAppStore.setState({ state: 'idle' });
    await expect(tickClipboardSync()).resolves.toBe(false);
    expect(mocks.clipboardRead).not.toHaveBeenCalled();
  });
});

describe('B6-11 重新载入日志去重', () => {
  beforeEach(() => {
    mocks.call.mockReset();
    resetStore();
  });

  it('重复「重新载入」不会把同一批日志反复追加', async () => {
    const repeated: LogEntry = { timestamp: '2026-01-01 10:00:00', event: 'DEVICE', message: '连接请求：S1' };
    useAppStore.setState({ logs: [{ ...repeated, seq: 1 }] });
    mocks.call.mockResolvedValue({ logs: [repeated] });

    await loadRecentLogs();
    await loadRecentLogs();

    const logs = useAppStore.getState().logs;
    expect(logs).toHaveLength(1);
    expect(logs[0].message).toBe(repeated.message);
  });

  it('新日志仍然追加到末尾', async () => {
    const oldEntry: LogEntry = { timestamp: '2026-01-01 10:00:00', event: 'DEVICE', message: '旧日志' };
    const fresh: LogEntry = { timestamp: '2026-01-01 10:00:01', event: 'DEVICE', message: '新日志' };
    useAppStore.setState({ logs: [{ ...oldEntry, seq: 1 }] });
    mocks.call.mockResolvedValue({ logs: [oldEntry, fresh] });

    await loadRecentLogs();

    const logs = useAppStore.getState().logs;
    expect(logs).toHaveLength(2);
    expect(logs[1].message).toBe('新日志');
  });
});

describe('B6-13 扫描叠加保护', () => {
  beforeEach(() => {
    mocks.call.mockReset();
    resetStore();
  });

  it('上一次扫描还没回来时不再发起第二次', async () => {
    useAppStore.setState({ busy: { scan: true } });
    await refreshDevices();
    expect(mocks.call).not.toHaveBeenCalled();
  });
});
