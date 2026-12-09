/** 设备身份（布局档的键）。
 *
 * 必须与引擎 padlend-core/src/service/engine.rs 的 layout_identity 一致：
 * hardwareSerial 去空白后非空优先，否则用 serial 去空白，都没有就是空串。
 * 前端把它作为 layout.save / remove 的 identity 传给引擎，尺寸/方向另算。
 */

import type { DeviceFacts } from '../api/types';

export function layoutIdentity(facts: DeviceFacts | null | undefined): string {
  return (facts?.hardwareSerial ?? '').trim() || (facts?.serial ?? '').trim();
}
