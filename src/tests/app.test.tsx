import { configure, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from '../App';
import { useAppStore } from '../store/appStore';

// 路由页是按需加载的懒 chunk：冷启动/CI 机器较慢时，首次 import 可能超过默认 1s。
configure({ asyncUtilTimeout: 15000 });

class ResizeObserverStub {
  observe() {}
  unobserve() {}
  disconnect() {}
}
vi.stubGlobal('ResizeObserver', ResizeObserverStub);
vi.stubGlobal('DOMPoint', class {
  constructor(public x: number, public y: number) {}
  matrixTransform() { return { x: this.x, y: this.y }; }
});

describe('应用外壳与核心交互（浏览器 mock 后端）', () => {
  beforeEach(() => {
    document.documentElement.dataset.theme = 'light';
    useAppStore.setState({
      hydrated: false, page: 'devices', theme: 'light', dialog: null,
      logs: [], devices: [], selectedSerial: '', toasts: [], configBanner: null,
    });
  });

  it('首屏渲染设备页，导航可切换且主题可切换', async () => {
    render(<App />);
    await waitFor(() => expect(screen.getByRole('heading', { level: 1, name: '设备' })).toBeTruthy());
    expect(screen.getByText('连接此设备')).toBeTruthy();
    expect(screen.getByText('设备详情')).toBeTruthy();
    expect(screen.queryByText(/连接平板后才会读取/)).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    await waitFor(() => expect(screen.getAllByRole('button', { name: '保存设置' }).length).toBeGreaterThan(0));
    expect(screen.getByText('鼠标')).toBeTruthy();
    expect(screen.getByText('关闭窗口时最小化到托盘')).toBeTruthy();

    // 2.8.1：默认主题改成亮色，切换按钮的文案随之是"切换到黑夜模式"。
    fireEvent.click(screen.getByRole('button', { name: '切换到黑夜模式' }));
    await waitFor(() => expect(document.documentElement.dataset.theme).toBe('dark'));

    fireEvent.click(screen.getByRole('navigation').querySelectorAll('button')[3]);
    await waitFor(() => expect(screen.getByText('事件日志')).toBeTruthy());
  });

  it('菜单与对话框按需加载', async () => {
    render(<App />);
    await waitFor(() => expect(screen.getByRole('heading', { level: 1, name: '设备' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: '菜单' }));
    await waitFor(() => expect(screen.getByText('运行诊断…')).toBeTruthy());
    fireEvent.click(screen.getByText('关于 PadLend…'));
    // 1.7.7 起「关于」是常驻页面：版本、仓库地址和检查更新都在页面上。
    await waitFor(() => expect(screen.getByRole('heading', { level: 1, name: '关于' })).toBeTruthy());
    expect(screen.getByText('https://github.com/measureer/PadLend')).toBeTruthy();
    expect(screen.getByRole('button', { name: '检查更新' })).toBeTruthy();
  });

  it('「有未保存的修改」徽章随草稿与已保存配置的差异出现和消失', async () => {
    render(<App />);
    await waitFor(() => expect(screen.getByRole('heading', { level: 1, name: '设备' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    await waitFor(() => expect(screen.getByText('杂项')).toBeTruthy());

    expect(screen.queryByText('有未保存的修改')).toBeNull();
    fireEvent.click(screen.getByRole('switch', { name: '剪贴板同步' }));
    await waitFor(() => expect(screen.getByText('有未保存的修改')).toBeTruthy());
    // 2.0.1：把值改回原样，徽章要自己消失，而不是必须点一次保存。
    fireEvent.click(screen.getByRole('switch', { name: '剪贴板同步' }));
    await waitFor(() => expect(screen.queryByText('有未保存的修改')).toBeNull());
  });
});
