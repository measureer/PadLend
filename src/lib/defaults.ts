/** 前端唯一一份默认配置。
 *
 * 值必须与 padlend-core/src/config.rs 里各 Cfg 的 Default 实现一致
 *（对照 tests/fixtures/config_default_saved.yaml）。默认值只许出现在本文件：
 * mock.ts / appStore.ts / configSchema.ts 都从这里导入，defaults.test.ts 会扫描
 * src/ 拦住第二份。
 */

import type { Config } from '../api/types';

/** 默认全局快捷键（设置页占位符与默认配置共用，避免再抄一份）。 */
export const DEFAULT_HOTKEYS: Config['hotkeys'] = {
  toggle: 'Ctrl+Alt+S',
  panic: 'Ctrl+Alt+Q',
  back: 'Ctrl+Alt+B',
  home: 'Ctrl+Alt+H',
  recents: 'Ctrl+Alt+R',
  notifications: 'Ctrl+Alt+N',
  power: 'Ctrl+Alt+P',
  volume_up: 'Ctrl+Alt+PageUp',
  volume_down: 'Ctrl+Alt+PageDown',
};

export function defaultConfig(): Config {
  return {
    version: 1,
    device: {
      serial: '',
      prefer_usb: true,
      // 与 padlend-core 的 DeviceCfg::default() 一致：2.5.4 起首装不自动连接。
      auto_connect: false,
      server_port: 1234,
      // 首装没有「上次连接的设备」：known/macs 必须为空，界面不能显示不存在的设备。
      known: [],
      macs: {},
    },
    // 与 padlend-core 的 PlacementCfg::default() 一致：monitor 空 = 主屏，span 0..1600。
    // 演示用的实时摆位是另一份（MockBackend.placement），按演示桌面单独算。
    placement: {
      monitor: '',
      edge: 'right',
      span_start: 0,
      span_end: 1600,
      offset: 0.5,
      scale: 1.0,
      corner_priority: 'right',
    },
    layouts: { devices: {} },
    motion: {
      gain: 1.0,
      report_hz: 125,
      hid_clamp: 127,
      entry_margin_px: 2,
      exit_overflow_px: 120,
      debounce_ms: 250,
      arm_px: 10,
      arm_window_ms: 80,
      edge_band_px: 1,
      boundary_inset_px: 0,
      px_per_count: 2.0,
    },
    keyboard: {
      forward: true,
      suppress_pc: true,
      layout: 'us',
      passthrough_keys: ['VK_LWIN', 'VK_RWIN'],
    },
    hotkeys: { ...DEFAULT_HOTKEYS },
    ui: {
      language: 'zh_CN',
      theme: 'light',
      tray_notifications: true,
      // 与 padlend-core 的 UiCfg::default() 一致：2.5.4 起首装默认收进托盘。
      close_to_tray: true,
    },
    misc: {
      clipboard_sync: true,
      keep_screen_on: false,
      restore_pointer_speed: -3,
      forward_audio: false,
    },
  };
}
