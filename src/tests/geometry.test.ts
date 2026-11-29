import { describe, expect, it } from 'vitest';
import type { Monitor, Placement, Segment } from '../api/types';
import {
  clamp01,
  clampScale,
  FIT_COVERAGE,
  fitBox,
  footprintSize,
  monitorForSegment,
  nearbySegments,
  pointSegmentDistance,
  resolveCorner,
  segmentLine,
  segmentOffset,
  tabletRect,
  tabletUiScale,
  unionRect,
} from '../lib/geometry';

const monitor: Monitor = {
  handle: 1,
  device: 'DISPLAY1',
  name: 'DISPLAY1',
  rect: { left: -1920, top: 0, right: 0, bottom: 1080, width: 1920, height: 1080 },
  dpi: 96,
  scale: 1,
  primary: true,
};

const right: Segment = { monitorHandle: 1, edge: 'right', spanStart: 0, spanEnd: 1080, length: 1080 };
const top: Segment = { monitorHandle: 1, edge: 'top', spanStart: -1920, spanEnd: 0, length: 1920 };
const placement: Placement = {
  monitorHandle: 1, edge: 'right', spanStart: 0, spanEnd: 1080, length: 1080,
  offset: 0.5, scale: 1, cornerPriority: null,
};

describe('画布几何（与 padlend-core/src/logic/geometry.rs 保持一致）', () => {
  it('负坐标显示器也能算出正确的边段', () => {
    expect(segmentLine(right, monitor)).toEqual({ x1: 0, y1: 0, x2: 0, y2: 1080 });
    expect(segmentLine(top, monitor)).toEqual({ x1: -1920, y1: 0, x2: 0, y2: 0 });
  });

  it('点到线段的距离按线段（不是无限直线）计算', () => {
    expect(pointSegmentDistance(right, monitor, 10, 540)).toBeCloseTo(10);
    expect(pointSegmentDistance(right, monitor, 10, 2000)).toBeCloseTo(Math.hypot(10, 920));
  });

  it('offset 落在 0..1 且中点为 0.5', () => {
    expect(clamp01(1.4)).toBe(1);
    expect(segmentOffset(right, 0, 540)).toBeCloseTo(0.5);
    expect(segmentOffset(right, 0, 5000)).toBe(1);
  });

  it('平板贴在右边缘外侧，段上投影对准平板中心', () => {
    const rect = tabletRect(placement, monitor, 3200, 2136);
    expect(rect.left).toBe(0);
    expect(rect.top).toBe(540 - 2136 / 2);
    expect(rect.width).toBe(3200);
  });

  it('scale 只改桌面足迹：0.5 时边长减半，设备像素不变', () => {
    const half = tabletRect({ ...placement, scale: 0.5 }, monitor, 3200, 2136);
    expect(half.width).toBe(1600);
    expect(half.height).toBe(1068);
    expect(half.left).toBe(0);
    expect(half.top).toBe(540 - 1068 / 2);
    // 映射比必须取整后的足迹（与引擎同一规则）。
    expect(footprintSize(3200, 2136, 0.375)).toEqual({ width: 1200, height: 801 });
  });

  it('画布标签比例跟随平板足迹（50% 的手机字号减半，不越出设备框）', () => {
    const phone = { width: 1176, height: 2400 };
    const half = footprintSize(phone.width, phone.height, 0.5);
    expect(tabletUiScale(half, phone)).toBe(0.5);
    expect(tabletUiScale(phone, phone)).toBe(1);
    expect(tabletUiScale({ width: 3200, height: 2136 }, { width: 3200, height: 2136 })).toBe(1);
  });

  it('scale 越界时夹到 0.1..4.0，NaN 回 1.0', () => {
    expect(clampScale(9)).toBe(4);
    expect(clampScale(0)).toBe(0.1);
    expect(clampScale(Number.NaN)).toBe(1);
  });

  it('只返回吸附带内的边段，找不到时退回最近一条', () => {
    const found = nearbySegments([right, top], [monitor], 10, 500);
    expect(found[0].segment).toBe(right);
    const fallback = nearbySegments([right], [monitor], 5000, 500);
    expect(fallback).toHaveLength(1);
  });

  it('角落裁决与引擎一致：方向明确时按方向，优先边不生效', () => {
    expect(resolveCorner(right, top, [80, 0], null).edge).toBe('right');
    // 80 vs 0 领先 100% > 15%：即使指定了优先边 top，也按拖动方向选 right（旧实现相反）
    expect(resolveCorner(right, top, [80, 0], 'top').edge).toBe('right');
  });

  it('方向不够明确时回落到优先边，阈值是 15%', () => {
    // right 方向得 dx=10，top 方向得 -dy=9：只领先 10% < 15%，用优先边
    expect(resolveCorner(right, top, [10, -9], 'top').edge).toBe('top');
    expect(resolveCorner(right, top, [10, -9], null).edge).toBe('right');
    // 10 vs 8 领先 20% > 15%：方向明确，忽略优先边
    expect(resolveCorner(right, top, [10, -8], 'top').edge).toBe('right');
  });

  it('反向拖动（最高分 ≤ 0）时直接按优先边', () => {
    expect(resolveCorner(right, top, [-10, 9], 'right').edge).toBe('right');
    expect(resolveCorner(right, top, [-10, 9], 'top').edge).toBe('top');
  });

  it('包围盒覆盖所有显示器和平板', () => {
    const tablet = tabletRect(placement, monitor, 3200, 2136);
    const box = unionRect([monitor.rect, tablet]);
    expect(box.left).toBe(monitor.rect.left);
    expect(box.right).toBe(tablet.right);
    expect(box.height).toBe(Math.max(monitor.rect.height, tablet.height));
  });

  it('初始视野让内容只占画布的一半，居中且受限方向留白均分', () => {
    const content = { left: 0, top: 0, right: 2560, bottom: 1600, width: 2560, height: 1600 };
    const box = fitBox(content, { width: 1527, height: 707 });
    // 画布比内容宽：高度受限，内容占 FIT_COVERAGE，视野框与画布同宽高比。
    expect(FIT_COVERAGE).toBeCloseTo(0.5, 6);
    expect(box.height).toBeCloseTo(1600 / FIT_COVERAGE, 6);
    expect(box.width / box.height).toBeCloseTo(1527 / 707, 6);
    // 居中：中心仍是内容中心，上下留白相等。
    expect(box.left + box.width / 2).toBeCloseTo(1280, 6);
    expect(box.top + box.height / 2).toBeCloseTo(800, 6);
    expect(1600 / box.height).toBeCloseTo(FIT_COVERAGE, 6);
  });

  it('内容比画布更宽时改成宽度受限，同样只占 FIT_COVERAGE', () => {
    // 双屏 4480×1600（宽高比 2.8）比画布（2.5）更宽：宽度受限。
    const content = { left: 0, top: 0, right: 4480, bottom: 1600, width: 4480, height: 1600 };
    const box = fitBox(content, { width: 1500, height: 600 });
    expect(box.width / box.height).toBeCloseTo(1500 / 600, 6);
    expect(4480 / box.width).toBeCloseTo(FIT_COVERAGE, 6);
    expect(box.left + box.width / 2).toBeCloseTo(2240, 6);
  });

  it('拿不到画布尺寸时退回等比留白，不抛异常', () => {
    const content = { left: -100, top: -50, right: 100, bottom: 50, width: 200, height: 100 };
    const box = fitBox(content, { width: 0, height: 0 });
    expect(box.width).toBeCloseTo(200 / FIT_COVERAGE, 6);
    expect(box.height).toBeCloseTo(100 / FIT_COVERAGE, 6);
    // 内容中心 (0,0) 落在视野框中心。
    expect(box.left + box.width / 2).toBeCloseTo(0, 6);
    expect(box.top + box.height / 2).toBeCloseTo(0, 6);
  });

  it('找不到显示器时返回 undefined 而不是抛异常', () => {
    expect(monitorForSegment([monitor], 999)).toBeUndefined();
  });
});
