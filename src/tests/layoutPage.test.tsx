import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, waitFor } from '@testing-library/react';
import type { Placement } from '../api/types';
import { defaultConfig } from '../lib/defaults';
import { useAppStore } from '../store/appStore';

const mocks = vi.hoisted(() => ({ call: vi.fn() }));

vi.mock('../api/client', () => ({
  backend: { call: mocks.call, setCloseToTray: vi.fn(), setTrayState: vi.fn(), isMock: false },
  isTauri: false,
  RPC: { layoutDesktop: 'layout.desktop', layoutSave: 'layout.save' },
}));

import { LayoutPage } from '../features/layout/LayoutPage';

const desktop = {
  monitors: [{
    handle: 1,
    device: '\\\\.\\DISPLAY1',
    name: 'DISPLAY1',
    rect: { left: 0, top: 0, right: 1920, bottom: 1080, width: 1920, height: 1080 },
    dpi: 96,
    scale: 1,
    primary: true,
  }],
  segments: [{ monitorHandle: 1, edge: 'left' as const, spanStart: 0, spanEnd: 1080, length: 1080 }],
  boundingBox: { left: 0, top: 0, right: 1920, bottom: 1080, width: 1920, height: 1080 },
};

const authoritative: Placement = {
  monitorHandle: 1, edge: 'left', spanStart: 0, spanEnd: 1080, length: 1080,
  offset: 0.75, scale: 1.25, cornerPriority: null,
};

const stale: Placement = {
  monitorHandle: 1, edge: 'right', spanStart: 0, spanEnd: 1080, length: 1080,
  offset: 0.5, scale: 1, cornerPriority: null,
};

afterEach(cleanup);

beforeAll(() => {
  Object.assign(SVGElement.prototype, {
    setPointerCapture: () => undefined,
    releasePointerCapture: () => undefined,
    hasPointerCapture: () => false,
    getScreenCTM: () => null,
  });
});

beforeEach(() => {
  mocks.call.mockReset();
  useAppStore.setState({
    config: defaultConfig(),
    facts: null,
    toasts: [],
    desktop: { monitors: [], segments: [], boundingBox: desktop.boundingBox },
    placement: stale,
    layoutDirty: true,
  });
});

describe('B6-3 布局页使用引擎返回的权威摆位', () => {
  it('layout.desktop 的 placement 覆盖前端旧预览，且不标脏', async () => {
    mocks.call.mockResolvedValue({ ...desktop, placement: authoritative });

    render(<LayoutPage />);

    await waitFor(() => {
      expect(useAppStore.getState().placement).toEqual(authoritative);
    });
    expect(useAppStore.getState().layoutDirty).toBe(false);
    expect(useAppStore.getState().desktop.monitors).toHaveLength(1);
  });

  it('读取失败时给出提示而不是静默吞掉', async () => {
    mocks.call.mockRejectedValue(new Error('engine down'));

    render(<LayoutPage />);

    await waitFor(() => {
      const toasts = useAppStore.getState().toasts;
      expect(toasts[toasts.length - 1]?.text).toBe('读取桌面布局失败：engine down');
    });
  });
});
