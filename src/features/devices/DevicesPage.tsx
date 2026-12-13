/** 设备页：扫描、连接 / 断开、无线添加、记忆设备移除与设备事实展示。 */

import { memo, useCallback, useEffect, useState } from 'react';
import type { DeviceItem } from '../../api/types';
import { Icon } from '../../components/Icon';
import { Banner, Button, Card, EmptyState, StatusPill } from '../../components/ui';
import { LOCATED_LABELS, formatLastSeen, presentState } from '../../lib/format';
import { cancelConnect, connectDevice, disconnectDevice, forgetDevice, refreshDevicesAndLocate } from '../../lib/actions';
import { useAppStore } from '../../store/appStore';

const DeviceRow = memo(function DeviceRow({ device, active, onSelect }: {
  device: DeviceItem;
  active: boolean;
  onSelect: (serial: string) => void;
}) {
  const serial = device.serial;
  const located = device.located ? (LOCATED_LABELS[device.located] ?? device.located) : '';
  const lastSeen = !device.online ? formatLastSeen(device.lastSeen) : '';
  // 用 div + role="button" 而不是 <button>：Chromium 里按钮内容默认不可选中，
  // 而这一行的序列号/最后在线时间正是用户要复制的东西。键盘可达性靠 tabIndex
  // 与 Enter/Space 手写，和原生按钮一致。
  return (
    <div
      role="button"
      tabIndex={0}
      className={`device-row ${active ? 'active' : ''}`}
      onClick={() => onSelect(serial)}
      onDoubleClick={() => void connectDevice(serial)}
      onKeyDown={(event) => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        onSelect(serial);
      }}
      title={device.locatedDetail || serial}
    >
      <span className="device-glyph"><Icon name={device.transport === '无线' ? 'wifi' : 'tablet'} size={18} /></span>
      <span className="device-row-main">
        <span className="device-row-head">{device.model || serial}</span>
        <span className="device-row-meta mono">
          {/* 前段可省略："最后在线 …" 单独一段且不收缩，窄屏下也不会被整行省略号吃掉。 */}
          <span className="device-row-meta-main">
            {serial} · {device.transport} · {device.online ? device.state : (located || '不在线')}
          </span>
          {lastSeen ? <span className="device-row-meta-when"> · 最后在线 {lastSeen}</span> : null}
        </span>
      </span>
      <span className={`badge ${device.online ? 'ok' : device.located === 'moved' ? 'warn' : ''}`}>
        {device.online ? '在线' : device.remembered ? '已记住' : device.state}
      </span>
    </div>
  );
});

function DetailItem({ label, value }: { label: string; value: string }) {
  return (
    <div className="detail-item">
      <div className="detail-label">{label}</div>
      <div className="detail-value mono">{value || '—'}</div>
    </div>
  );
}

export function DevicesPage() {
  const devices = useAppStore((s) => s.devices);
  const selected = useAppStore((s) => s.selectedSerial);
  const setSelected = useAppStore((s) => s.setSelectedSerial);
  const error = useAppStore((s) => s.deviceError);
  const hint = useAppStore((s) => s.scanHint);
  // 只订阅用到的两个 busy 键：其它键（add 等）翻转时不触发本页重渲染（参考 Shell.tsx 的写法）。
  const busyScan = useAppStore((s) => s.busy.scan);
  const busyConnect = useAppStore((s) => s.busy.connect);
  // 断开是独立动作：用它控制详情卡里的「断开连接」loading，而不是复用 busy.connect（B6-2）。
  const busyDisconnect = useAppStore((s) => s.busy.disconnect);
  const facts = useAppStore((s) => s.facts);
  const state = useAppStore((s) => s.state);
  const openDialog = useAppStore((s) => s.openDialog);
  const visibleState = presentState(state, facts, Boolean(busyConnect));
  const onSelect = useCallback((serial: string) => setSelected(serial), [setSelected]);
  const chosen = devices.find((d) => d.serial === selected);
  // 「从列表移除」会真的断开并清掉 config.device.serial，必须二次确认（B6-7）。
  const [confirmRemove, setConfirmRemove] = useState('');
  useEffect(() => {
    if (!confirmRemove) return undefined;
    // 4 秒没确认就撤回，避免按钮一直停在「确认移除」。
    const timer = window.setTimeout(() => setConfirmRemove(''), 4000);
    return () => window.clearTimeout(timer);
  }, [confirmRemove]);
  const removing = chosen ? confirmRemove === chosen.serial : false;

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">设备</h1>
        </div>
        <div className="page-actions">
          <span className="badge accent">{hint || '准备扫描…'}</span>
          <Button icon="refresh" onClick={() => void refreshDevicesAndLocate()} loading={Boolean(busyScan)}>刷新设备</Button>
          <Button icon="add" onClick={() => openDialog('addDevice')}>添加设备</Button>
        </div>
      </div>

      {error && <div className="error-strip"><Banner tone="err">{error}</Banner></div>}

      <div className="grid-2">
        <Card
          title="设备列表"
          footer={
            <>
              {busyConnect ? (
                // 连接可能卡在选设备/握手阶段十几秒，必须给用户一个出口。
                <Button variant="danger" icon="close" onClick={() => void cancelConnect()}>
                  取消连接
                </Button>
              ) : (
                <Button
                  variant="primary"
                  icon="link"
                  onClick={() => void connectDevice(selected)}
                  disabled={!selected}
                >
                  连接此设备
                </Button>
              )}
              <Button
                icon="trash"
                variant={removing ? 'danger' : 'default'}
                onClick={() => {
                  if (!chosen) return;
                  if (!removing) {
                    setConfirmRemove(chosen.serial);
                    return;
                  }
                  setConfirmRemove('');
                  void forgetDevice(chosen.serial);
                }}
                // 引擎每条设备都带非空 id（注册表行有 record_id 兜底，扫描行 id=serial），
                // 旧条件 !remembered && !id 恒为 false；这里只按「有没有选中」禁用。
                disabled={!chosen}
              >
                {removing ? '确认移除' : '从列表移除'}
              </Button>
            </>
          }
        >
          {devices.length === 0 ? (
            <EmptyState
              title="未检测到设备"
              hint={'USB 连接：插上数据线并在平板上允许「USB 调试」。\n无线连接：点右上角「添加设备」，输入平板上的 IP 与端口。'}
            />
          ) : (
            <div className="device-list">
              {devices.map((device) => (
                <DeviceRow
                  key={device.id || device.serial}
                  device={device}
                  active={device.serial === selected}
                  onSelect={onSelect}
                />
              ))}
            </div>
          )}
        </Card>

        <Card title="设备详情" desc="连接后显示型号、序列号与真实屏幕参数。">
          <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--sp-3)', marginBottom: 'var(--sp-5)' }}>
            <StatusPill state={visibleState} />
            <div style={{ minWidth: 0 }}>
              <div style={{ fontWeight: 600, fontSize: 'var(--fs-16)' }}>
                {facts ? facts.model || facts.serial : '尚未连接平板'}
              </div>
              <div className="muted" style={{ fontSize: 'var(--fs-12)' }}>
                {facts ? facts.serial : '连接后显示型号、序列号与真实屏幕参数'}
              </div>
            </div>
          </div>
          <div className="detail-grid">
            <DetailItem label="型号" value={facts?.model || ''} />
            <DetailItem label="序列号" value={facts?.serial || ''} />
            <DetailItem label="分辨率" value={facts ? `${facts.width} × ${facts.height}` : ''} />
            <DetailItem label="方向" value={facts ? (facts.orientation === 'landscape' ? '横屏' : '竖屏') : ''} />
            <DetailItem label="输入比例" value={facts ? facts.xscale.toFixed(3) : ''} />
            <DetailItem label="指针速度" value={facts ? String(facts.pointerSpeed) : ''} />
          </div>
          <div style={{ marginTop: 'var(--sp-5)' }}>
            <Button
              variant="danger"
              icon="unlink"
              onClick={() => void disconnectDevice()}
              disabled={!facts}
              loading={Boolean(busyDisconnect)}
            >
              断开连接
            </Button>
          </div>
        </Card>
      </div>
    </div>
  );
}
