import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useAppStore } from '../store/appStore';

const mocks = vi.hoisted(() => ({ call: vi.fn(), checkUpdate: vi.fn() }));

vi.mock('../api/client', () => ({
  backend: { call: mocks.call, checkUpdate: mocks.checkUpdate, isMock: false },
  isTauri: true,
  RPC: {},
}));

import { checkUpdates } from '../lib/actions';

beforeEach(() => {
  mocks.checkUpdate.mockReset();
  useAppStore.setState({ version: '2.8.0', update: { checking: false, result: null, error: '', checkedAt: '' } });
});

describe('B6-10 检查更新只走 Rust 路径', () => {
  it('Rust 失败时原样呈现原因，并提示网络/代理，不再回退 fetch', async () => {
    const fetchSpy = vi.fn();
    vi.stubGlobal('fetch', fetchSpy);
    mocks.checkUpdate.mockRejectedValue(new Error('HTTP 403: rate limit exceeded'));

    await checkUpdates();

    const update = useAppStore.getState().update;
    expect(update.checking).toBe(false);
    expect(update.result).toBeNull();
    expect(update.error).toContain('HTTP 403: rate limit exceeded');
    expect(update.error).toContain('检查更新失败');
    expect(update.error).toContain('网络或系统代理');
    expect(fetchSpy).not.toHaveBeenCalled();
    vi.unstubAllGlobals();
  });
});
