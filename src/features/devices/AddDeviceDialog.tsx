/** 添加无线设备：地址补全、端口校验、6 位配对码校验，与旧版文案一致。 */

import { useState } from 'react';
import { Button, Modal, TextInput } from '../../components/ui';
import { addDevice } from '../../lib/actions';
import { normalizeDeviceAddress, validateDeviceAddress } from '../../lib/deviceAddress';
import { useAppStore } from '../../store/appStore';

export function AddDeviceDialog() {
  const close = () => useAppStore.getState().openDialog(null);
  const busy = useAppStore((s) => s.busy.add);
  const [address, setAddress] = useState('');
  const [code, setCode] = useState('');
  const [error, setError] = useState('');

  const submit = async () => {
    if (busy) return;
    const problem = validateDeviceAddress(address, code);
    if (problem) {
      setError(problem);
      return;
    }
    setError('');
    // 失败时把引擎给出的真实原因留在弹窗里（原来只弹一条 toast，用户回头还得重来）。
    const result = await addDevice(normalizeDeviceAddress(address), code.trim());
    if (!result.ok && result.message) setError(result.message);
  };

  return (
    <Modal
      title="添加无线设备"
      subtitle="用无线调试把平板接入；首次配对需要平板上的 6 位配对码。"
      onClose={close}
      footer={
        <>
          <Button variant="ghost" onClick={close}>取消</Button>
          <Button variant="primary" icon="link" loading={Boolean(busy)} onClick={submit}>
            {busy ? '连接中…' : code.trim() ? '配对并连接' : '连接'}
          </Button>
        </>
      }
    >
      <div style={{ display: 'grid', gap: 'var(--sp-5)' }}>
        <div className="help-block" style={{ marginTop: 0 }}>
          在平板的「开发者选项 → 无线调试」里查看 IP 地址和端口；首次使用点「使用配对码配对设备」，
          把 6 位配对码填到下面。地址支持 IP、主机名和 [IPv6]:端口；跨网或 VPN 也能连，
          只要电脑能访问平板的调试端口。mDNS 自动发现通常只在同一局域网有效。
        </div>
        <div className="field">
          <label className="field-label" htmlFor="addr">设备地址</label>
          <TextInput
            id="addr"
            label="设备地址"
            value={address}
            onChange={(value) => { setAddress(value); setError(''); }}
            placeholder="IP、主机名或 [IPv6]:端口，例如 192.168.1.23:5555"
            invalid={Boolean(error) && !code}
            onKeyDown={(e) => { if (e.key === 'Enter') submit(); }}
          />
        </div>
        <div className="field">
          <label className="field-label" htmlFor="code">配对码</label>
          <TextInput
            id="code"
            label="配对码"
            value={code}
            onChange={(value) => { setCode(value.replace(/\D/g, '').slice(0, 6)); setError(''); }}
            placeholder="配对码（首次配对时填 6 位数字，可留空）"
            maxLength={6}
            onKeyDown={(e) => { if (e.key === 'Enter') submit(); }}
          />
        </div>
        {busy && !error && (
          <div className="banner warn">
            正在连接…首次连接需要十几秒（平板端要启动服务）；平板弹出「允许调试」时请点允许。
          </div>
        )}
        {error && <div className="banner err">{error}</div>}
      </div>
    </Modal>
  );
}
