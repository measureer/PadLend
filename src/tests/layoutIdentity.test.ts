import { describe, expect, it } from 'vitest';
import type { DeviceFacts } from '../api/types';
import { layoutIdentity } from '../lib/layout';

function facts(over: Partial<DeviceFacts>): DeviceFacts {
  return {
    serial: 'R58M3C0ABCDE',
    model: 'HONOR MagicPad 3',
    width: 3200,
    height: 2136,
    orientation: 'landscape',
    xscale: 1,
    pointerSpeed: -3,
    hardwareSerial: '',
    ...over,
  };
}

describe('布局身份与引擎 layout_identity 对齐', () => {
  it('hardwareSerial 去空白后优先', () => {
    expect(layoutIdentity(facts({ hardwareSerial: '  HW-001  ', serial: 'R58' }))).toBe('HW-001');
  });

  it('没有 hardwareSerial 时退回 serial 去空白', () => {
    expect(layoutIdentity(facts({ hardwareSerial: '', serial: ' 192.168.1.9:5555 ' }))).toBe('192.168.1.9:5555');
    expect(layoutIdentity(facts({ hardwareSerial: '   ', serial: 'R58' }))).toBe('R58');
  });

  it('没有设备时为空串（引擎 layout_remove 据此报「没有可删除的布局」）', () => {
    expect(layoutIdentity(null)).toBe('');
    expect(layoutIdentity(undefined)).toBe('');
  });
});
