/** 统一传输层。组件只认识 Backend 接口，不知道自己跑在 Tauri 还是浏览器里。 */

import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { readText, writeText } from '@tauri-apps/plugin-clipboard-manager';
import { MockBackend, type EventHandler } from './mock';

export interface Backend {
  readonly isMock: boolean;
  call<T>(method: string, params?: Record<string, unknown>): Promise<T>;
  on(event: string, handler: EventHandler): () => void;
  clipboardRead(): Promise<string>;
  clipboardWrite(text: string): Promise<void>;
  windowMinimize(): Promise<void>;
  windowToggleMaximize(): Promise<void>;
  windowClose(): Promise<void>;
  openPath(path: string): Promise<void>;
  openUrl(url: string): Promise<void>;
  /** 检查更新：网络请求在 Rust 侧（WinHTTP，能走系统代理、不受 CORS 限制）。 */
  checkUpdate(): Promise<{ tag: string; release: unknown }>;
  setCloseToTray(enabled: boolean): Promise<void>;
  setTrayState(captured: boolean, connected: boolean, device: string): Promise<void>;
  /** 唯一的退出入口：引擎收尾 + 关服务 + 退出进程都在这里完成。 */
  shutdown(): Promise<void>;
}

function normalizeError(error: unknown): Error {
  if (error instanceof Error) return error;
  if (typeof error === 'string') return new Error(error);
  if (error && typeof error === 'object' && 'message' in error) {
    return new Error(String((error as { message: unknown }).message));
  }
  return new Error(String(error));
}

class TauriBackend implements Backend {
  readonly isMock = false;

  async call<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    try {
      return await invoke<T>('rpc', { method, params });
    } catch (error) {
      throw normalizeError(error);
    }
  }

  on(event: string, handler: EventHandler): () => void {
    let unlisten: UnlistenFn | null = null;
    let cancelled = false;
    void listen(event, (payload) => handler(payload.payload))
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }

  clipboardRead(): Promise<string> {
    return readText();
  }

  clipboardWrite(text: string): Promise<void> {
    return writeText(text);
  }

  async windowMinimize(): Promise<void> {
    await getCurrentWindow().minimize();
  }

  async windowToggleMaximize(): Promise<void> {
    await getCurrentWindow().toggleMaximize();
  }

  async windowClose(): Promise<void> {
    await getCurrentWindow().close();
  }

  async openPath(path: string): Promise<void> {
    try {
      // 走外壳自己的 open_path 命令：插件前端的 plugin:opener|open_path 受 capability
      // 的 path scope 限制（清单里没给 scope，任何路径都拒），命令层没有这层约束。
      await invoke('open_path', { path });
    } catch (error) {
      // Rust 命令返回 Err(String)，Tauri 直接以裸字符串 reject；不包一层
      // Error 的话上层读 .message 会得到 undefined（1.7.5 前的「无法打开：undefined」）。
      throw normalizeError(error);
    }
  }

  async openUrl(url: string): Promise<void> {
    try {
      await invoke('open_url', { url });
    } catch (error) {
      throw normalizeError(error);
    }
  }

  async checkUpdate(): Promise<{ tag: string; release: unknown }> {
    try {
      return await invoke<{ tag: string; release: unknown }>('check_update');
    } catch (error) {
      throw normalizeError(error);
    }
  }

  async setCloseToTray(enabled: boolean): Promise<void> {
    await invoke('set_close_to_tray', { enabled });
  }

  async setTrayState(captured: boolean, connected: boolean, device: string): Promise<void> {
    await invoke('set_tray_state', { captured, connected, device });
  }

  async shutdown(): Promise<void> {
    // 先让引擎自己收尾（app.shutdown 走 RPC 表，不再裸写字符串）；再交给外壳
    // 关服务并退出进程。以前这里还单独 invoke('service_shutdown')，与 quit_app
    // 内部的 bridge.shutdown() 重复执行，壳侧最多要白等 8 秒。
    await this.call(RPC.appShutdown).catch(() => undefined);
    await invoke('quit_app').catch(() => undefined);
  }
}

function isTauriRuntime(): boolean {
  return (
    typeof window !== 'undefined' &&
    ('__TAURI_INTERNALS__' in window || '__TAURI__' in window)
  );
}

export const isTauri = isTauriRuntime();

export const backend: Backend = isTauri ? new TauriBackend() : new MockBackend();

/** 业务方法名集中在这里，避免字符串散落在各页面。 */
export const RPC = {
  bootstrap: 'app.bootstrap',
  appShutdown: 'app.shutdown',
  configSave: 'config.save',
  devicesScan: 'devices.scan',
  devicesLocate: 'devices.locate',
  devicesConnect: 'devices.connect',
  devicesDisconnect: 'devices.disconnect',
  devicesCancel: 'devices.cancel',
  devicesAdd: 'devices.add',
  devicesRemove: 'devices.remove',
  layoutDesktop: 'layout.desktop',
  layoutInitial: 'layout.initial',
  layoutSave: 'layout.save',
  engineToggle: 'engine.toggle',
  enginePanic: 'engine.panic',
  engineReconnect: 'engine.reconnect',
  engineInjectClipboard: 'engine.inject_clipboard',
  // 指针校准三步（引擎侧 methods.rs 有收录，此前前端用裸字符串调用、绕过了本表）。
  pointerCalibrateBegin: 'pointer.calibrate_begin',
  pointerCalibrateState: 'pointer.calibrate_state',
  pointerCalibrateEnd: 'pointer.calibrate_end',
  diagnosticsRun: 'diagnostics.run',
  diagnosticsExport: 'diagnostics.export',
  diagnosticsStatic: 'diagnostics.static',
  systemPaths: 'system.paths',
  wizardCheck: 'wizard.check',
  logsRecent: 'logs.recent',
} as const;
