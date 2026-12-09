import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { act } from 'react';
import { cleanup, render } from '@testing-library/react';
import type { Desktop, Placement } from '../api/types';
import { DesktopCanvas, __test__ } from '../features/layout/DesktopCanvas';

const desktop: Desktop = {
  monitors: [{
    handle: 1,
    device: '\\\\.\\DISPLAY1',
    name: 'DISPLAY1',
    rect: { left: 0, top: 0, right: 1920, bottom: 1080, width: 1920, height: 1080 },
    dpi: 96,
    scale: 1,
    primary: true,
  }],
  segments: [
    { monitorHandle: 1, edge: 'left', spanStart: 0, spanEnd: 1080, length: 1080 },
    { monitorHandle: 1, edge: 'right', spanStart: 0, spanEnd: 1080, length: 1080 },
  ],
  boundingBox: { left: 0, top: 0, right: 1920, bottom: 1080, width: 1920, height: 1080 },
};

const placement: Placement = {
  monitorHandle: 1, edge: 'right', spanStart: 0, spanEnd: 1080, length: 1080,
  offset: 0.5, scale: 1, cornerPriority: null,
};

/** jsdom 没实现指针捕获与 getScreenCTM：补上空实现，toScene 会走 ctm=null 的退路。 */
afterEach(cleanup);

beforeAll(() => {
  Object.assign(SVGElement.prototype, {
    setPointerCapture: () => undefined,
    releasePointerCapture: () => undefined,
    hasPointerCapture: () => false,
    getScreenCTM: () => null,
  });
});

function pointer(target: Element, type: string, x: number, y: number): void {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, { button: 0, buttons: 1, pointerId: 1, clientX: x, clientY: y });
  target.dispatchEvent(event);
}

describe('B6-5 单击平板不产生未保存改动', () => {
  it('按下再松开、位置没变时不提交 placement', () => {
    const onChange = vi.fn();
    const { container } = render(
      <DesktopCanvas desktop={desktop} placement={placement} facts={null} fitNonce={0} onPlacementChange={onChange} />,
    );
    const svg = container.querySelector('svg.canvas-svg')!;
    const tablet = container.querySelector('rect.canvas-tablet')!;
    expect(tablet).toBeTruthy();

    act(() => {
      pointer(tablet, 'pointerdown', 200, 200);
    });
    // 按在平板上必须进入拖动分支（而不是平移）：否则下面的断言会因为没触发而假通过。
    expect(svg.getAttribute('class')).toContain('dragging');

    act(() => {
      pointer(svg, 'pointerup', 200, 200);
    });
    expect(onChange).not.toHaveBeenCalled();
  });
});

describe('samePlacement 字段级判定', () => {
  it('八个字段任一不同才算改动', () => {
    expect(__test__.samePlacement(placement, { ...placement })).toBe(true);
    expect(__test__.samePlacement(placement, { ...placement, offset: 0.4 })).toBe(false);
    expect(__test__.samePlacement(placement, { ...placement, scale: 1.25 })).toBe(false);
    expect(__test__.samePlacement(placement, { ...placement, edge: 'left' })).toBe(false);
    expect(__test__.samePlacement(placement, { ...placement, cornerPriority: 'top' })).toBe(false);
  });
});
