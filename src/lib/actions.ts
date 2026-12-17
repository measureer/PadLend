/** 界面动作编排层：组件只调用这里的语义化函数，不直接写 IPC 字符串。 */

import { backend, isTauri, RPC } from '../api/client';
import type {
  Bootstrap,
  Config,
  DeviceItem,
  DiagnosticsResult,
  LogEntry,
  Placement,
  SystemPaths,
  Theme,
} from '../api/types';
import { useAppStore } from '../store/appStore';
import type { SettingsPatch } from './configSchema';
import { layoutIdentity } from './layout';
import { fetchLatestRelease, resultFromTag } from './updates';

const store = () => useAppStore.getState();

export function applyTheme(theme: Theme): void {
  document.documentElement.dataset.theme = theme;
  useAppStore.getState().setTheme(theme);
}

let tabletClipboardSuppressUntil = 0;
/** PC 剪贴板里最后一次同步过的内容：既是 PC→平板 的去重依据，也用来挡住「平板→PC→平板」的回写环。 */
let lastPcClipboard = '';
let clipboardTickInFlight = false;

export async function noteTabletClipboard(text: string): Promise<void> {
  if (!text || !store().config.misc.clipboard_sync) return;
  tabletClipboardSuppressUntil = Date.now() + 1000;
  // 抑制窗只有 1s，过期后 tickClipboardSync 会从 PC 剪贴板读到同一段文本；
  // 不把它记成「已同步」就会再发回平板，形成回写环（B6-9）。
  const written = await backend.clipboardWrite(text).then(() => true).catch(() => false);
  if (written) {
    lastPcClipboard = text;
    store().pushToast('平板剪贴板已同步到 PC');
  }
}

/** 只在接管期间、且剪贴板内容真的变化时才发请求（500ms 轮询 + 去重）。 */
export async function tickClipboardSync(): Promise<boolean> {
  const s = store();
  if (clipboardTickInFlight || !s.config.misc.clipboard_sync || s.state !== 'captured') return false;
  if (Date.now() < tabletClipboardSuppressUntil) return false;
  clipboardTickInFlight = true;
  try {
    const text = await backend.clipboardRead().catch(() => '');
    if (!text || text === lastPcClipboard) return false;
    // await 期间可能已经交还控制权/关闭同步：注入前重新核对当前状态。
    const now = store();
    if (!now.config.misc.clipboard_sync || now.state !== 'captured') return false;
    const injected = await backend
      .call(RPC.engineInjectClipboard, { text })
      .then(() => true)
      .catch(() => false);
    if (!injected) return false;
    lastPcClipboard = text;
    return true;
  } finally {
    clipboardTickInFlight = false;
  }
}

export async function bootstrap(): Promise<void> {
  // ready 事件可能先于本调用完成 hydrate（events.ts 的 ready 处理器有同样的守卫）；
  // 已 hydrate 就跳过整套启动流程，避免重复扫描与叠加副作用。
  if (store().hydrated) return;
  try {
    const data = await backend.call<Bootstrap>(RPC.bootstrap);
    // ready 事件可能在 RPC 返回前先到并完成 hydrate：此时不能再覆盖期间到达的状态/日志。
    if (store().hydrated) return;
    store().hydrate(data);
    applyTheme(data.theme);
    const paths = await backend.call<SystemPaths>(RPC.systemPaths).catch(() => store().paths);
    store().setPaths(paths);
    await backend.setCloseToTray(data.config.ui.close_to_tray).catch(() => undefined);
    await syncTray();
    // 浏览器演示模式支持 ?page=layout&theme=light，方便直接预览各页面与主题；
    // Tauri 运行时仍以 config.ui.theme 与默认设备页为准。
    if (backend.isMock) {
      const query = new URLSearchParams(window.location.search);
      const page = query.get('page');
      if (page === 'layout' || page === 'settings' || page === 'logs' || page === 'devices') {
        store().setPage(page);
      }
      const theme = query.get('theme');
      if (theme === 'light' || theme === 'dark') applyTheme(theme);
    }
    if (data.firstRun) store().openDialog('wizard');
    // 首屏不阻塞；扫描与局域网查找按刷新按钮的同一顺序跑，避免两边同时探测
    // 同一个端点时，局域网查找先返回「找不到」把列表盖成离线。
    void refreshDevicesAndLocate();
  } catch (error) {
    store().pushToast(`业务服务连接失败：${(error as Error).message}`, 'err');
  }
}

export async function syncTray(): Promise<void> {
  const s = store();
  const captured = s.state === 'captured';
  // connected 不再单独存一份：bootstrap.connected 恒等于 facts!==null（engine.rs 的
  // snapshot 就是这么算的），复用 facts 避免第二个状态位漂移。
  await backend
    .setTrayState(captured, s.facts !== null, s.facts?.serial ?? '')
    .catch(() => undefined);
}

export async function refreshDevices(): Promise<void> {
  // adb 扫描是秒级外部进程：上一次还没回来时再点「设备」标签只合并成一次（B6-13）。
  if (store().busy.scan) return;
  store().setBusy('scan', true);
  try {
    const result = await backend.call<{ devices: DeviceItem[]; hint: string; error: string }>(RPC.devicesScan);
    store().setDevices(result.devices, result.error);
    store().setScanHint(result.hint);
  } catch (error) {
    store().setScanHint('扫描失败');
    store().setDeviceError((error as Error).message);
  } finally {
    store().setBusy('scan', false);
  }
}

export async function locateDevices(): Promise<void> {
  try {
    await backend.call(RPC.devicesLocate);
  } catch {
    // 局域网查找是尽力而为，失败保持原列表。
  }
}

/**
 * 手动刷新设备。
 *
 * 扫描本身会把注册表里已知的无线端点接回来（端口没变、只是 adb 连接丢了的情况）；
 * 再跑一次局域网查找补上「换了端口 / 换了 IP」的地址，最后重新扫描，让刚定位到的
 * 设备立刻出现在列表里。三步都不抛错，刷新按钮只关心最终列表。
 */
export async function refreshDevicesAndLocate(): Promise<void> {
  await refreshDevices();
  // 扫描已经把目标设备接回来时就不必再等局域网查找：mDNS/ARP 探测在平板关机
  // 时每个端点要等满超时，刷新按钮不该因此卡上好几秒。
  const { config, devices } = useAppStore.getState();
  const target = config.device.serial;
  const targetOnline = target
    ? devices.some((device) => device.online && device.serial === target)
    : devices.some((device) => device.online);
  if (targetOnline) return;
  await locateDevices();
  await refreshDevices();
}

export async function connectDevice(serial: string): Promise<void> {
  if (!serial) {
    store().setDeviceError('请选择一个已授权的设备');
    return;
  }
  if (store().busy.connect) return;
  store().setDeviceError('');
  store().setBusy('connect', true);
  store().appendLogs([makeLog('DEVICE', `连接请求：${serial}`)]);
  try {
    const result = await backend.call<{ ok: boolean; message: string; cancelled?: boolean }>(RPC.devicesConnect, { serial });
    if (result.cancelled) return;
    if (!result.ok) {
      store().setDeviceError(result.message);
      store().pushToast(result.message, 'err');
    } else {
      store().pushToast(`已连接 ${serial}`);
    }
    void refreshDevices();
  } catch (error) {
    const message = (error as Error).message;
    store().setDeviceError(message);
    store().pushToast(message, 'err');
  } finally {
    store().setBusy('connect', false);
  }
}

/**
 * 中止进行中的连接。服务端的 devices.connect 轮询到取消标记后会立刻返回，
 * 清 busy.connect 的是那个请求自己的 finally——这里不清，否则按钮会提前复原。
 */
export async function cancelConnect(): Promise<void> {
  store().appendLogs([makeLog('DEVICE', '取消连接')]);
  try {
    await backend.call(RPC.devicesCancel);
    store().setDeviceError('连接已取消');
    store().pushToast('已取消连接');
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  }
}

export async function disconnectDevice(): Promise<void> {
  // 断开连接与「连接中」是两个状态：共用 busy.connect 会让断开期间出现
  // 「取消连接」按钮、状态胶囊显示「连接中」（B6-2）。
  store().setBusy('disconnect', true);
  store().appendLogs([makeLog('DEVICE', '断开当前设备')]);
  try {
    await backend.call(RPC.devicesDisconnect);
    store().pushToast('已断开平板');
    void refreshDevices();
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  } finally {
    store().setBusy('disconnect', false);
  }
}

/**
 * 添加无线设备（配对 + 连接）。
 *
 * 返回失败原因而不是只弹 toast：对话框要把真实原因（端口不可达、配对码过期…）
 * 留在弹窗里，用户改地址重试时还看得见。
 */
export async function addDevice(address: string, code: string): Promise<{ ok: boolean; message: string }> {
  store().setBusy('add', true);
  try {
    const result = await backend.call<{ ok: boolean; message: string }>(RPC.devicesAdd, { address, code });
    if (!result.ok) {
      const message = result.message || '添加失败';
      store().pushToast(message, 'err');
      return { ok: false, message };
    }
    store().openDialog(null);
    store().pushToast('无线设备已添加');
    void refreshDevices();
    return { ok: true, message: '' };
  } catch (error) {
    const message = (error as Error).message;
    store().pushToast(message, 'err');
    return { ok: false, message };
  } finally {
    store().setBusy('add', false);
  }
}

export async function forgetDevice(serial: string): Promise<void> {
  try {
    await backend.call(RPC.devicesRemove, { serial });
    void refreshDevices();
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  }
}

export async function saveLayout(placement: Placement): Promise<void> {
  const s = store();
  // 与引擎 layout_identity 同口径（hardwareSerial 优先、去空白），见 lib/layout.ts。
  const identity = layoutIdentity(s.facts);
  const orientation = s.facts?.orientation || '';
  try {
    const result = await backend.call<{ config: Config; placement: Placement }>(RPC.layoutSave, {
      placement,
      identity,
      orientation,
    });
    s.setConfig(result.config);
    s.setPlacement(result.placement, false);
    s.pushToast('布局已保存，立即生效');
  } catch (error) {
    s.pushToast((error as Error).message, 'err');
  }
}

/**
 * 删除当前设备当前方向的布局档，引擎会清掉 config.layouts 里这一格并回退到全局摆位（P1-8）。
 * 只清前端预览是不够的：那样按钮会变回 disabled，旧布局重启后原样回来。
 */
export async function removeLayout(identity: string, orientation: string): Promise<void> {
  const s = store();
  try {
    const result = await backend.call<{
      ok: boolean;
      removed: boolean;
      config: Config;
      placement?: Placement | null;
    }>(RPC.layoutSave, { identity, orientation, remove: true });
    s.setConfig(result.config);
    // 引擎的 layout_remove 总是带回当前生效的摆位（删除后回退全局，或 null），
    // 不需要再补读 layout.initial（旧回退分支不可达，早已被引擎保证）。
    s.removeLayout(result.placement ?? null);
    if (result.removed) s.pushToast('已移除该方向布局，回退到全局摆位');
    else s.pushToast('当前方向没有自定义布局', 'warn');
  } catch (error) {
    s.pushToast((error as Error).message, 'err');
  }
}

export async function saveConfig(patch: SettingsPatch, successText = '设置已保存'): Promise<boolean> {
  const s = store();
  try {
    const result = await backend.call<{ config: Config; issues: string[]; path: string }>(RPC.configSave, { patch });
    s.setConfig(result.config, result.issues);
    s.setConfigBanner({ tone: 'ok', text: `${successText} · ${result.path}` });
    s.pushToast(successText);
    await backend.setCloseToTray(result.config.ui.close_to_tray).catch(() => undefined);
    return true;
  } catch (error) {
    const message = (error as Error).message;
    s.setConfigBanner({ tone: 'err', text: message });
    s.pushToast(message, 'err');
    return false;
  }
}

export async function toggleTheme(): Promise<void> {
  const s = store();
  const previous = s.theme;
  const next: Theme = previous === 'dark' ? 'light' : 'dark';
  applyTheme(next); // CSS 变量切换，不需要重渲染任何业务组件
  const ok = await saveConfig({ ui: { ...s.config.ui, theme: next } }, '主题已切换');
  // 保存失败时必须回滚 DOM 与 store，否则界面和 config.ui.theme 分叉，重启后跳回旧主题。
  if (!ok) {
    applyTheme(previous);
    s.pushToast('主题未保存，已恢复原主题', 'warn');
  }
}

export async function toggleManual(): Promise<void> {
  try {
    await backend.call(RPC.engineToggle);
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  }
}

export async function panic(): Promise<void> {
  try {
    await backend.call(RPC.enginePanic);
    store().pushToast('已急停，输入交还系统', 'warn');
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  }
}

export async function reconnect(): Promise<void> {
  try {
    await backend.call(RPC.engineReconnect);
    store().pushToast('指针已重新同步');
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  }
}

export async function runDiagnostics(): Promise<void> {
  const s = store();
  s.setDiagnostics({ collecting: true, status: '正在采集 …', progress: '' });
  try {
    const result = await backend.call<DiagnosticsResult>(RPC.diagnosticsRun);
    // 引擎会把序列号脱敏成 "<serial>"，状态栏直接用按设备事实缓存里的真序列号，
    // 读不到就只报「已脱敏」，别把脱敏占位符当成设备名显示出来。
    const who = s.facts?.serial || (result.device.serial ? '序列号已脱敏' : '未检测到设备');
    s.setDiagnostics({
      collecting: false,
      status: `采集完成 · ${who}`,
      text: result.text,
      progress: '',
    });
  } catch (error) {
    s.setDiagnostics({ collecting: false, status: `采集失败：${(error as Error).message}` });
  }
}

export async function exportDiagnostics(): Promise<void> {
  try {
    const result = await backend.call<{ path: string }>(RPC.diagnosticsExport);
    store().setDiagnostics({ status: `已导出：${result.path}` });
    // 引擎优先写 Downloads、其次桌面（diagnostics.rs 的 default_export_dir），不能写死「桌面」。
    store().pushToast(`诊断包已导出：${result.path}`);
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  }
}

export async function copyStaticDiagnostics(): Promise<void> {
  try {
    const result = await backend.call<{ text: string }>(RPC.diagnosticsStatic);
    await backend.clipboardWrite(result.text);
    store().pushToast('诊断摘要已复制');
  } catch (error) {
    store().pushToast((error as Error).message, 'err');
  }
}

export async function openPath(kind: 'config' | 'logs' | 'notices'): Promise<void> {
  const paths = store().paths;
  const target = kind === 'config' ? paths.configPath : kind === 'logs' ? paths.logDir : paths.noticesPath;
  if (!isTauri || !target) {
    store().pushToast(`路径：${target || '（演示模式）'}`, 'warn');
    return;
  }
  try {
    await backend.openPath(target);
  } catch (error) {
    store().pushToast(`无法打开：${(error as Error).message}`, 'err');
  }
}

/** 检查更新：拉 GitHub 最新 release，结果放 store，由「检查更新」对话框展示。 */
export async function checkUpdates(): Promise<void> {
  const s = store();
  s.setUpdate({ checking: true, error: '' });
  const checkedAt = new Date().toLocaleString('zh-CN');
  // 外壳里只走 Rust（WinHTTP：能用系统代理）。以前失败后回退到 fetch，但
  // tauri.conf.json 的 CSP 只放行 ipc:，api.github.com 必被 WebView 拦掉，
  // 用户看到的只是一个 CSP 报错，真实原因（403/超时/代理）全被掩盖（B6-10）。
  if (isTauri) {
    try {
      const payload = await backend.checkUpdate();
      s.setUpdate({ checking: false, result: resultFromTag(s.version, payload.tag, payload.release), error: '', checkedAt });
    } catch (error) {
      const message = (error as Error).message || String(error);
      s.setUpdate({ checking: false, result: null, error: `检查更新失败：${message}（请检查网络或系统代理）`, checkedAt });
    }
    return;
  }
  // 浏览器预览没有 Rust 外壳，只能直接 fetch GitHub（仅开发预览用）。
  try {
    const result = await fetchLatestRelease(s.version);
    s.setUpdate({ checking: false, result, error: '', checkedAt });
  } catch (error) {
    s.setUpdate({ checking: false, result: null, error: (error as Error).message, checkedAt });
  }
}

/** 用系统默认浏览器打开网页（更新下载页、Release 页）。 */
export async function openUrl(url: string): Promise<void> {
  if (!isTauri) {
    store().pushToast(`链接：${url}`, 'warn');
    return;
  }
  try {
    await backend.openUrl(url);
  } catch (error) {
    store().pushToast(`无法打开链接：${(error as Error).message}`, 'err');
  }
}

export async function wizardCheck(step: number): Promise<{ ok: boolean; text: string }> {
  return backend.call<{ ok: boolean; text: string }>(RPC.wizardCheck, { step });
}

export async function wizardFinish(autoConnect: boolean, closeToTray: boolean): Promise<void> {
  const ok = await saveConfig(
    {
      device: { ...store().config.device, auto_connect: autoConnect },
      ui: { ...store().config.ui, close_to_tray: closeToTray },
    },
    '首次设置已完成',
  );
  if (ok) store().openDialog(null);
}

export async function quitApp(): Promise<void> {
  // 唯一退出入口：backend.shutdown() 自己完成「引擎收尾 + 关服务 + 退出进程」。
  // 不用 windowClose()：close_to_tray=true 时它会被 prevent_close 拦下，只隐藏
  // 窗口，进程/托盘/遮罩都还在；也不再由调用方按 isTauri 分叉到第二个方法。
  await backend.shutdown().catch(() => undefined);
}

/** 日志内容指纹：引擎每次「重新载入」都返回最近 200 条，其中大部分已经在 store 里。
 *  引擎不下发稳定序号（types.ts 的 seq 是前端本地加的），只能按内容三元组去重（B6-11）。 */
function logKey(entry: LogEntry): string {
  return `${entry.timestamp}\u0000${entry.event}\u0000${entry.message}`;
}

export async function loadRecentLogs(): Promise<void> {
  try {
    const result = await backend.call<{ logs: LogEntry[] }>(RPC.logsRecent, { limit: 200 });
    // 以前直接 append：点五次「重新载入」就多出 1000 行重复，把新日志挤出 2000 条上限。
    const seen = new Set(store().logs.map(logKey));
    const fresh: LogEntry[] = [];
    for (const entry of result.logs) {
      const key = logKey(entry);
      if (seen.has(key)) continue;
      seen.add(key);
      fresh.push(entry);
    }
    store().appendLogs(fresh);
  } catch {
    // 日志是旁路信息，加载失败不影响主流程。
  }
}

export function makeLog(event: string, message: string): LogEntry {
  const now = new Date();
  return {
    timestamp: now.toTimeString().slice(0, 8) + '.' + String(now.getMilliseconds()).padStart(3, '0'),
    event,
    message,
  };
}
