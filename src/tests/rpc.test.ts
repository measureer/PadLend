import { describe, expect, it, vi } from 'vitest';
import { RPC } from '../api/client';

const sources = import.meta.glob('../api/*.ts', {
  query: '?raw',
  import: 'default',
  eager: true,
}) as Record<string, string>;

const clientSource =
  Object.entries(sources).find(([file]) => file.endsWith('/client.ts'))?.[1] ?? '';

describe('RPC 方法表', () => {
  it('与 methods 白名单的 26 项逐项自洽', () => {
    const entries = Object.entries(RPC);
    expect(entries).toHaveLength(26);
    for (const [key, value] of entries) {
      expect(key).toMatch(/^[a-z][A-Za-z0-9]*$/);
      expect(typeof value).toBe('string');
      expect(value.trim().length).toBeGreaterThan(0);
      expect(value).toMatch(/^[a-z]+(\.[a-z_]+)+$/);
    }
    expect(RPC.appShutdown).toBe('app.shutdown');
  });

  it('不再收录后端已删除的三个死 RPC', () => {
    const methods = Object.values(RPC);
    expect(methods).not.toContain('config.get');
    expect(methods).not.toContain('engine.state');
    expect(methods).not.toContain('engine.metrics');
  });

  it('app.shutdown 只经 RPC.appShutdown 出现，退出链路不再裸写或双发', () => {
    expect(clientSource.match(/'app\.shutdown'/g) ?? []).toHaveLength(1);
    expect(clientSource).toContain('RPC.appShutdown');
    // 注释里可以提旧实现，命令本身不能再被调用。
    const clientCode = clientSource.replace(/\/\/.*$/gm, '');
    expect(clientCode).not.toMatch(/invoke\(['"]service_shutdown['"]/);
  });

  it('TauriBackend.shutdown 先走 app.shutdown，再调用 quit_app', async () => {
    const invoke = vi.fn().mockResolvedValue(undefined);
    vi.resetModules();
    vi.doMock('@tauri-apps/api/core', () => ({ invoke }));
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const { backend } = await import('../api/client');

    await backend.shutdown();

    expect(invoke).toHaveBeenNthCalledWith(1, 'rpc', { method: 'app.shutdown', params: {} });
    expect(invoke).toHaveBeenNthCalledWith(2, 'quit_app');
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });
});
