/** 全应用唯一的事件订阅点：后端推送 → 精确更新对应 slice。
 * 组件不注册全局监听，也不轮询；这正是旧版「1s QTimer + 全量重建」的替代。 */

import { backend } from '../api/client';
import type { Bootstrap, Config, DeviceFacts, DeviceItem, LogEntry, Metrics, Placement } from '../api/types';
import * as actions from '../lib/actions';
import { makeLog } from '../lib/actions';
import { useAppStore } from './appStore';

const s = () => useAppStore.getState();

async function handleTrayAction(action: string): Promise<void> {
  switch (action) {
    case 'toggle':
      await actions.toggleManual();
      break;
    case 'reconnect':
      await actions.reconnect();
      break;
    case 'open-config':
      await actions.openPath('config');
      break;
    case 'copy-diagnostics':
      await actions.copyStaticDiagnostics();
      break;
    case 'about':
      // 1.7.7 起「关于」是页面而不是对话框：切页即可，窗口已经在放出来之前唤到前台。
      s().setPage('about');
      break;
    case 'run-diagnostics':
      s().openDialog('diagnostics');
      void actions.runDiagnostics();
      break;
    case 'wizard':
      s().openDialog('wizard');
      break;
    // 'quit' 与 'open-logs' 由壳内直接处理（src-tauri/src/tray.rs），不会走到这里。
    default:
      break;
  }
}

export function connectEvents(): () => void {
  const unsubscribers = [
    backend.on('ready', (payload) => {
      const data = payload as Bootstrap;
      if (!s().hydrated) {
        s().hydrate(data);
        actions.applyTheme(data.theme);
      }
    }),
    backend.on('state', (payload) => {
      const p = payload as { new: string };
      s().setState(p.new ?? '');
      void actions.syncTray();
    }),
    backend.on('metrics', (payload) => s().setMetrics(payload as Metrics)),
    backend.on('facts', (payload) => {
      s().setFacts((payload ?? null) as DeviceFacts | null);
      void actions.syncTray();
    }),
    backend.on('devices', (payload) => {
      const p = payload as { devices: DeviceItem[]; error?: string };
      // error 缺省时不传（保留旧错误）；引擎的 devices 事件总是带 error，成功时是空串。
      s().setDevices(p.devices ?? [], p.error);
    }),
    backend.on('placement', (payload) => {
      // 引擎还带 reason（saved / removed / global…），前端有意不消费：提示文案由
      // 各动作自己给，这里只同步摆位与未保存标记，避免同一个原因提示两遍。
      const p = payload as { placement: Placement | null; dirty: boolean };
      s().setPlacement(p.placement, Boolean(p.dirty));
    }),
    backend.on('config', (payload) => {
      const p = payload as { config: Config; issues: string[] };
      s().setConfig(p.config, p.issues ?? []);
    }),
    backend.on('log', (payload) => s().appendLogs([payload as LogEntry])),
    backend.on('clipboard', (payload) => {
      const p = payload as { text: string };
      void actions.noteTabletClipboard(p.text);
    }),
    backend.on('orientation', (payload) => {
      const facts = payload as DeviceFacts;
      s().appendLogs([makeLog('ORIENT', `平板旋转为${facts?.orientation === 'landscape' ? '横屏' : '竖屏'}`)]);
      // 旋转事件本身就带着新的事实（宽高已互换）；立刻写进 store，
      // 不必等下一轮 facts 轮询，标题栏/设备页/布局页同时对齐。
      if (facts && typeof facts.width === 'number') s().setFacts(facts);
    }),
    backend.on('diagnostics:progress', (payload) => {
      const p = payload as { label: string };
      s().setDiagnostics({ progress: `${p.label} …` });
    }),
    backend.on('service:disconnected', () => {
      // 服务进程没了：只弹 toast 会让顶栏继续显示「接管中」、后续 RPC 全失败。
      // 清掉所有「已连接/已接管」的派生状态，让界面如实回到未连接（B6-8）。
      const state = s();
      state.pushToast('业务服务已断开，请重启应用', 'err');
      state.setState('');
      state.setFacts(null);
      state.setMetrics({});
      state.setBusy('connect', false);
      state.setBusy('scan', false);
      state.setDeviceError('业务服务已断开，请重启应用');
    }),
    backend.on('tray:action', (payload) => {
      const p = payload as { action: string };
      void handleTrayAction(p.action);
    }),
    backend.on('tray:minimized', () => s().pushToast('PadLend 已收进托盘，仍在后台运行')),
    backend.on('app:present', () => s().setPage('devices')),
  ];
  return () => unsubscribers.forEach((off) => off());
}
