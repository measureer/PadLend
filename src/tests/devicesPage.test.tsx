import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act } from 'react';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { defaultConfig } from '../lib/defaults';
import { useAppStore } from '../store/appStore';

const mocks = vi.hoisted(() => ({ call: vi.fn() }));

vi.mock('../api/client', () => ({
  backend: { call: mocks.call, setCloseToTray: vi.fn(), setTrayState: vi.fn(), isMock: false },
  isTauri: false,
  RPC: {
    devicesScan: 'devices.scan',
    devicesRemove: 'devices.remove',
    devicesDisconnect: 'devices.disconnect',
    devicesConnect: 'devices.connect',
    devicesCancel: 'devices.cancel',
  },
}));

import { DevicesPage } from '../features/devices/DevicesPage';

const device = {
  serial: 'R58M3C0ABCDE',
  id: '',
  state: 'device',
  model: 'HONOR MagicPad 3',
  transport: 'USB',
  online: true,
  remembered: false,
  located: '',
  locatedDetail: '',
  lastSeen: '',
};

afterEach(cleanup);

function resetStore(): void {
  useAppStore.setState({
    config: defaultConfig(),
    devices: [device],
    selectedSerial: device.serial,
    facts: null,
    state: 'idle',
    busy: {},
    deviceError: '',
    scanHint: '',
    toasts: [],
  });
}

beforeEach(() => {
  mocks.call.mockReset();
  mocks.call.mockImplementation(async (rpc: string) => {
    if (rpc === 'devices.scan') return { devices: [device], hint: '1 台在线', error: '' };
    return {};
  });
  resetStore();
});

describe('B6-7 从列表移除需要二次确认', () => {
  it('第一次点击只切换成确认，第二次才真的移除', async () => {
    render(<DevicesPage />);

    // 旧条件 !remembered && !id 在扫描行（remembered=false、id=serial）上恒为 false，按钮永远可点。
    const remove = screen.getByRole('button', { name: /从列表移除/ });
    expect((remove as HTMLButtonElement).disabled).toBe(false);

    fireEvent.click(remove);
    expect(screen.getByRole('button', { name: /确认移除/ })).toBeTruthy();
    expect(mocks.call).not.toHaveBeenCalledWith('devices.remove', expect.anything());

    fireEvent.click(screen.getByRole('button', { name: /确认移除/ }));
    await waitFor(() => {
      expect(mocks.call).toHaveBeenCalledWith('devices.remove', { serial: device.serial });
    });
  });
});

describe('B6-2 断开连接不显示「取消连接」', () => {
  it('busy.connect 控制取消连接，busy.disconnect 只让断开按钮转圈', () => {
    useAppStore.setState({
      facts: {
        serial: device.serial, model: device.model, width: 3200, height: 2136, orientation: 'landscape',
        xscale: 1, pointerSpeed: -3, hardwareSerial: 'HW1',
      },
      busy: { connect: true },
    });
    render(<DevicesPage />);
    expect(screen.queryByRole('button', { name: /取消连接/ })).toBeTruthy();
    expect((screen.getByRole('button', { name: /断开连接/ }) as HTMLButtonElement).disabled).toBe(false);

    // 断开期间：不能出现「取消连接」，断开按钮进入 loading（disabled）。
    act(() => {
      useAppStore.setState({ busy: { connect: false, disconnect: true } });
    });
    expect(screen.queryByRole('button', { name: /取消连接/ })).toBeNull();
    expect((screen.getByRole('button', { name: /断开连接/ }) as HTMLButtonElement).disabled).toBe(true);
  });
});
