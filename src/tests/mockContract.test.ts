import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MockBackend } from '../api/mock';
import type { Bootstrap, DiagnosticsResult } from '../api/types';

let backend: MockBackend;

beforeEach(() => {
  vi.useFakeTimers();
  backend = new MockBackend();
});

afterEach(() => {
  vi.useRealTimers();
});

/**
 * 演示后端的 call 里有 90–920ms 的人为延迟；用假时钟推进，别让契约测试真的等待。
 * 不用 runAllTimersAsync：指标时钟是 setInterval，会把假时钟跑进死循环。
 */
async function call<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  const pending = backend.call<T>(method, params);
  await vi.advanceTimersByTimeAsync(1200);
  return pending;
}

describe('演示后端与真实引擎的行为契约', () => {
  it('校准在交还 / 急停时 active 转 false，计数保留', async () => {
    await call('pointer.calibrate_begin');
    const running = await call<{ active: boolean }>('pointer.calibrate_state');
    expect(running.active).toBe(true);

    await call('engine.toggle'); // captured → 交还
    const handedBack = await call<{ active: boolean; countsY: number }>('pointer.calibrate_state');
    expect(handedBack.active).toBe(false);
    expect(handedBack.countsY).toBe(688);

    await call('pointer.calibrate_begin');
    await call('engine.panic');
    const afterPanic = await call<{ active: boolean }>('pointer.calibrate_state');
    expect(afterPanic.active).toBe(false);
  });

  it('最后一个订阅者退订后停掉指标时钟', async () => {
    const handler = vi.fn();
    const off = backend.on('metrics', handler);
    await vi.advanceTimersByTimeAsync(2100);
    expect(handler).toHaveBeenCalledTimes(1);

    off();
    await vi.advanceTimersByTimeAsync(5000);
    expect(handler).toHaveBeenCalledTimes(1);
  });

  it('移除设备会改 config.device.serial 并下发 config 事件', async () => {
    const bootstrap = await call<Bootstrap>('app.bootstrap');
    // 演示数据可以有「上次连接的设备」，但它来自 demoConfig，不是默认配置。
    expect(bootstrap.config.device.known).toEqual(['192.168.1.23:5555']);

    await call('devices.connect', { serial: 'R58M3C0ABCDE' });
    const seen: { config: { device: { serial: string } } }[] = [];
    backend.on('config', (payload) => seen.push(payload as never));

    const result = await call<{ config: { device: { serial: string } } }>('devices.remove', {
      serial: 'R58M3C0ABCDE',
    });

    expect(result.config.device.serial).toBe('192.168.1.23:5555');
    expect(seen.length).toBeGreaterThanOrEqual(1);
    expect(seen[seen.length - 1].config.device.serial).toBe('192.168.1.23:5555');
  });

  it('诊断概要与引擎一致：六行、设备打码；无设备时 errors 非空', async () => {
    const withDevice = await call<DiagnosticsResult>('diagnostics.run');
    expect(withDevice.summary).toHaveLength(6);
    expect(withDevice.summary[0]).toBe('设备：R58M3C0ABCDE（device）');
    expect(withDevice.errors).toEqual([]);
    expect(withDevice.device).toEqual({ serial: '<serial>', state: 'device' });

    await call('devices.remove', { serial: 'R58M3C0ABCDE' });
    await call('devices.remove', { serial: '192.168.1.23:5555' });

    const empty = await call<DiagnosticsResult>('diagnostics.run');
    expect(empty.summary[0]).toBe('设备：未检测到设备');
    expect(empty.errors.length).toBeGreaterThan(0);
    expect(empty.device.serial).toBe('');
  });

  it('连接等待期间取消返回 cancelled:true', async () => {
    const pending = backend.call<{ ok: boolean; cancelled?: boolean }>('devices.connect', {
      serial: 'R58M3C0ABCDE',
    });
    await vi.advanceTimersByTimeAsync(430); // 外层延迟结束，正在 connecting
    const cancel = backend.call('devices.cancel');
    await vi.advanceTimersByTimeAsync(200);
    await cancel;
    await vi.advanceTimersByTimeAsync(600);

    const result = await pending;
    expect(result).toMatchObject({ ok: false, cancelled: true });
  });
});
