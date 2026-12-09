import { describe, expect, it } from 'vitest';
import { DEFAULT_HOTKEYS, defaultConfig } from '../lib/defaults';
import { useAppStore } from '../store/appStore';

const sources = import.meta.glob('../**/*.{ts,tsx}', {
  query: '?raw',
  import: 'default',
  eager: true,
}) as Record<string, string>;

describe('默认配置只有一份', () => {
  it('除 lib/defaults.ts 外不再出现默认值字面量', () => {
    const duplicated = Object.entries(sources)
      .filter(([file]) => !file.endsWith('/defaults.ts'))
      .filter(([, text]) =>
        /server_port:\s*1234/.test(text) ||
        /span_end:\s*1600/.test(text) ||
        /px_per_count:\s*2\.0\b/.test(text) ||
        /entry_margin_px:\s*2\b/.test(text),
      )
      .map(([file]) => file);
    expect(duplicated).toEqual([]);
  });

  it('默认配置没有「上次连接的设备」，且每次都是独立副本', () => {
    const first = defaultConfig();
    expect(first.device.known).toEqual([]);
    expect(first.device.macs).toEqual({});
    first.device.known.push('192.0.2.1:5555');
    first.keyboard.passthrough_keys.push('X');
    const second = defaultConfig();
    expect(second.device.known).toEqual([]);
    expect(second.keyboard.passthrough_keys).not.toContain('X');
  });

  it('应用初始状态在 hydrate 前不显示任何设备', () => {
    const { config, devices, facts } = useAppStore.getState();
    expect(config.device.known).toEqual([]);
    expect(config.device.macs).toEqual({});
    expect(devices).toEqual([]);
    expect(facts).toBeNull();
  });

  it('默认快捷键与 Rust HotkeyCfg 默认值一致', () => {
    expect(DEFAULT_HOTKEYS).toMatchObject({
      toggle: 'Ctrl+Alt+S',
      panic: 'Ctrl+Alt+Q',
      back: 'Ctrl+Alt+B',
      home: 'Ctrl+Alt+H',
      recents: 'Ctrl+Alt+R',
      notifications: 'Ctrl+Alt+N',
      power: 'Ctrl+Alt+P',
      volume_up: 'Ctrl+Alt+PageUp',
      volume_down: 'Ctrl+Alt+PageDown',
    });
    expect(defaultConfig().hotkeys).toEqual(DEFAULT_HOTKEYS);
  });
});
