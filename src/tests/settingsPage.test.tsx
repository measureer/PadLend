import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act } from 'react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { defaultConfig } from '../lib/defaults';
import { useAppStore } from '../store/appStore';

const mocks = vi.hoisted(() => ({ call: vi.fn() }));

vi.mock('../api/client', () => ({
  backend: { call: mocks.call, setCloseToTray: vi.fn().mockResolvedValue(undefined), setTrayState: vi.fn(), isMock: false },
  isTauri: false,
  RPC: { configSave: 'config.save' },
}));

import { SettingsPage } from '../features/settings/SettingsPage';

const AUTO = '打开软件自动连接上次连接的设备';
const KEEP_ON = '保持平板亮屏';

afterEach(cleanup);

function resetStore(): void {
  useAppStore.setState({
    config: defaultConfig(),
    configIssues: [],
    configPath: 'C:/tmp/config.yaml',
    configBanner: null,
    toasts: [],
  });
}

beforeEach(() => {
  mocks.call.mockReset();
  resetStore();
});

describe('B6-1 设置页与引擎推来的配置', () => {
  it('没有未保存改动时，引擎的新配置会同步进草稿（改回原值也不再失联）', () => {
    render(<SettingsPage />);
    expect(screen.getByRole('switch', { name: KEEP_ON }).getAttribute('aria-checked')).toBe('false');

    const pushed = useAppStore.getState().config;
    act(() => {
      useAppStore.setState({ config: { ...pushed, misc: { ...pushed.misc, keep_screen_on: true } } });
    });

    expect(screen.getByRole('switch', { name: KEEP_ON }).getAttribute('aria-checked')).toBe('true');
  });

  it('编辑期间引擎推配置：本页草稿不被覆盖，脏标记保留', () => {
    render(<SettingsPage />);
    fireEvent.click(screen.getByRole('switch', { name: AUTO }));
    expect(screen.getByText('有未保存的修改')).toBeTruthy();

    const pushed = useAppStore.getState().config;
    act(() => {
      useAppStore.setState({
        config: { ...pushed, device: { ...pushed.device, serial: 'DELETED' } },
      });
    });

    // 用户正在改的开关不会被引擎推送冲掉；serial 这类本页不编辑的字段以引擎为准
    // （下一次保存只发 auto_connect，所以不会把旧 serial 写回去）。
    expect(screen.getByRole('switch', { name: AUTO }).getAttribute('aria-checked')).toBe('true');
    expect(useAppStore.getState().config.device.serial).toBe('DELETED');
  });

  it('保存只提交本页拥有的字段：device 只带 auto_connect，不带 serial/placement', async () => {
    const base = useAppStore.getState().config;
    const saved = { ...base, device: { ...base.device, auto_connect: true } };
    mocks.call.mockResolvedValue({ config: saved, issues: [], path: 'C:/tmp/config.yaml' });
    render(<SettingsPage />);

    fireEvent.click(screen.getByRole('switch', { name: AUTO }));
    await act(async () => {
      // 设置页顶部与底部各有一个「保存设置」，任点一个都走同一条保存路径。
      fireEvent.click(screen.getAllByRole('button', { name: /保存设置/ })[0]);
    });

    const patch = mocks.call.mock.calls[0][1].patch;
    expect(patch.device).toEqual({ auto_connect: true });
    expect(patch).not.toHaveProperty('placement');
    expect(patch.device).not.toHaveProperty('serial');
  });

  it('「放弃修改」回到引擎当前配置并清掉脏标记', () => {
    render(<SettingsPage />);
    fireEvent.click(screen.getByRole('switch', { name: AUTO }));
    expect(screen.getByText('有未保存的修改')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: /放弃修改/ }));

    expect(screen.queryByText('有未保存的修改')).toBeNull();
    expect(screen.getByRole('switch', { name: AUTO }).getAttribute('aria-checked')).toBe('false');
  });
});