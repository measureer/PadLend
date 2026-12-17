/** 桌面布局画布（SVG）。
 *
 * 性能要点：
 * - 拖动/平移/缩放只改 DOM transform，不触发 React 重渲染（旧版每次移动都重建 QGraphicsScene）；
 * - pointermove 用 rAF 合帧；主题色走 CSS 变量，不逐帧解析调色板；
 * - 按在平板本体才拖动设备，按空白处 = 平移画布（2.5.4）；
 * - 只在 pointerup 提交一次 Placement，父组件才重渲染；
 * - 视野只在显示器变化 / 用户点「显示全部」/ 画布尺寸变化（且用户还没动过视野）时重算，
 *   拖动不会重置缩放。
 */

import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { Desktop, DeviceFacts, Edge, Placement } from '../../api/types';
import { removeLayout } from '../../lib/actions';
import { layoutIdentity } from '../../lib/layout';
import { attachViewModifiers } from './viewModifiers';
import {
  clampScale,
  fitBox,
  isVertical,
  monitorForSegment,
  nearbySegments,
  resolveCorner,
  segmentLine,
  segmentOffset,
  tabletRect,
  tabletUiScale,
  unionRect,
  type ScoredSegment,
} from '../../lib/geometry';

const SNAP_BAND = 64;
const MIN_ZOOM = 0.02;
const MAX_ZOOM = 8;
const DEFAULT_TABLET = { width: 3200, height: 2136 };
/** 右键菜单的缩放预设（100% = 真实像素，与引擎默认 scale=1.0 一致）。 */
const SCALE_PRESETS: [number, string][] = [
  [0.5, '50%'],
  [0.75, '75%'],
  [1, '100%'],
  [1.25, '125%'],
  [1.5, '150%'],
];

interface View { k: number; tx: number; ty: number }

interface Props {
  desktop: Desktop;
  placement: Placement | null;
  facts: DeviceFacts | null;
  fitNonce: number;
  onPlacementChange: (placement: Placement | null) => void;
}

function segKey(segment: { monitorHandle: number; edge: Edge; spanStart: number; spanEnd: number }): string {
  return `${segment.monitorHandle}:${segment.edge}:${segment.spanStart}:${segment.spanEnd}`;
}

/** 摆位是否一模一样：单击、双击预览旋转、按了 Shift 却没拖动都不该产生「未保存」改动（B6-5）。 */
function samePlacement(a: Placement, b: Placement): boolean {
  return a.monitorHandle === b.monitorHandle
    && a.edge === b.edge
    && a.spanStart === b.spanStart
    && a.spanEnd === b.spanEnd
    && a.length === b.length
    && a.offset === b.offset
    && a.scale === b.scale
    && a.cornerPriority === b.cornerPriority;
}

/** 只给单测用：字段级比较是 B6-5 的核心，单独测比每次都造一遍指针事件便宜。 */
export const __test__ = { samePlacement };

export const DesktopCanvas = memo(function DesktopCanvas({ desktop, placement, facts, fitNonce, onPlacementChange }: Props) {
  const frameRef = useRef<HTMLDivElement | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const viewportRef = useRef<SVGGElement | null>(null);
  const tabletRef = useRef<SVGGElement | null>(null);
  const viewRef = useRef<View>({ k: 1, tx: 0, ty: 0 });
  /** 用户自己滚轮/平移过视野：此时改窗口大小不要重新铺画面，免得把他看的位置冲掉。 */
  const viewDirtyRef = useRef(false);
  const dragRef = useRef<{ originX: number; originY: number; start: Placement; placement: Placement; corner: Edge | null; shiftHandled: boolean } | null>(null);
  const panRef = useRef<{ x: number; y: number; tx: number; ty: number } | null>(null);
  const rafRef = useRef(0);
  const pendingRef = useRef<{ x: number; y: number } | null>(null);
  const spaceRef = useRef(false);
  const shiftRef = useRef(false);
  /** 上一次 highlight 已着色的吸附目标；目标没变就跳过整段 class 重写。 */
  const highlightKeyRef = useRef<string | null>(null);
  const tabletSizeRef = useRef({ ...DEFAULT_TABLET });
  const [sizeNonce, setSizeNonce] = useState(0);
  const [fit, setFit] = useState({ x: 0, y: 0, w: 4480, h: 1600 });
  const [ctx, setCtx] = useState<{ x: number; y: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  const [customOpen, setCustomOpen] = useState(false);
  const [customScale, setCustomScale] = useState('100');

  const tablet = useMemo(() => {
    void sizeNonce;
    if (!placement) return null;
    const monitor = monitorForSegment(desktop.monitors, placement.monitorHandle);
    if (!monitor) return null;
    return tabletRect(placement, monitor, tabletSizeRef.current.width, tabletSizeRef.current.height);
  }, [placement, desktop.monitors, sizeNonce]);

  const applyView = useCallback(() => {
    const { k, tx, ty } = viewRef.current;
    viewportRef.current?.setAttribute('transform', `translate(${tx} ${ty}) scale(${k})`);
  }, []);

  const fitView = useCallback(() => {
    const monitorRects = desktop.monitors.map((m) => m.rect);
    const base = unionRect(monitorRects.length ? monitorRects : [{ left: 0, top: 0, right: 1920, bottom: 1080, width: 1920, height: 1080 }]);
    const content = unionRect(tablet ? [base, tablet] : [base]);
    // 内容在受限方向只占画布一半：旧版 6% 固定留白会让单显示器压满画面。
    const frame = frameRef.current;
    const box = fitBox(content, { width: frame?.clientWidth ?? 0, height: frame?.clientHeight ?? 0 });
    setFit({ x: box.left, y: box.top, w: box.width, h: box.height });
    viewRef.current = { k: 1, tx: 0, ty: 0 };
    viewDirtyRef.current = false;
    applyView();
  }, [desktop.monitors, tablet, applyView]);

  const fitRef = useRef(fitView);
  fitRef.current = fitView;
  // 只跟「平板有没有」走：tablet 本身每次落位都会变，放进依赖就会一松手就把视野重置。
  const hasTablet = tablet !== null;
  useEffect(() => { fitRef.current(); }, [fitNonce, desktop.monitors, hasTablet]);

  // 窗口缩放 / 最大化后画布宽高比变了，重新铺一次画面；用户已经自己缩放过就保持原样。
  useEffect(() => {
    const el = frameRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    let raf = 0;
    const observer = new ResizeObserver(() => {
      // 拖动中改窗口大小会很别扭，等下一次 fit 再说。
      if (viewDirtyRef.current || dragRef.current) return;
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => { raf = 0; fitRef.current(); });
    });
    observer.observe(el);
    return () => {
      cancelAnimationFrame(raf);
      observer.disconnect();
    };
  }, []);

  // 桌面拓扑变化时边段线随重挂载回到初始 class，缓存随之失效；清掉让下一次 highlight 重新着色。
  useEffect(() => { highlightKeyRef.current = null; }, [desktop]);

  // 平板实际尺寸由设备事实决定：旋转后 width/height 互换，画布必须跟着换。
  // （1.7.5 之前只有双击预览能改尺寸，引擎报来的竖屏尺寸从没被用上，
  //  于是出现「设备页写着竖屏、布局页还是横的」。）
  const factsWidth = facts?.width ?? 0;
  const factsHeight = facts?.height ?? 0;
  useEffect(() => {
    if (factsWidth <= 0 || factsHeight <= 0) return;
    const current = tabletSizeRef.current;
    if (current.width === factsWidth && current.height === factsHeight) return;
    tabletSizeRef.current = { width: factsWidth, height: factsHeight };
    setSizeNonce((n) => n + 1);
  }, [factsWidth, factsHeight]);

  // 形状变了（旋转 / 双击预览）后视野要跟着重算，否则竖屏平板可能整个跑到画布外。
  // 放在下一次渲染之后：此时 tablet 已经按新尺寸算好，fitRef 里的闭包也是新的。
  useEffect(() => {
    if (sizeNonce === 0) return;
    fitRef.current();
  }, [sizeNonce]);

  useEffect(() => {
    // Space/Shift 的置位、复位与「窗口失焦兜底」都在 viewModifiers 里（B6-4）。
    const detachModifiers = attachViewModifiers(spaceRef, shiftRef, () => fitRef.current());
    const svg = svgRef.current;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const ctm = svg?.getScreenCTM();
      if (!ctm) return;
      const point = new DOMPoint(e.clientX, e.clientY).matrixTransform(ctm.inverse());
      const view = viewRef.current;
      const sceneX = (point.x - view.tx) / view.k;
      const sceneY = (point.y - view.ty) / view.k;
      const k = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, view.k * Math.pow(1.0015, -e.deltaY)));
      viewRef.current = { k, tx: point.x - k * sceneX, ty: point.y - k * sceneY };
      viewDirtyRef.current = true;
      applyView();
    };
    svg?.addEventListener('wheel', onWheel, { passive: false });
    return () => {
      detachModifiers();
      svg?.removeEventListener('wheel', onWheel);
      cancelAnimationFrame(rafRef.current);
    };
  }, [applyView]);

  /** 屏幕坐标 → viewBox 坐标 → 场景坐标（含缩放/平移）。 */
  const toScene = useCallback((clientX: number, clientY: number): { sceneX: number; sceneY: number; vx: number; vy: number } => {
    const ctm = svgRef.current?.getScreenCTM();
    if (!ctm) return { sceneX: 0, sceneY: 0, vx: 0, vy: 0 };
    const point = new DOMPoint(clientX, clientY).matrixTransform(ctm.inverse());
    const { k, tx, ty } = viewRef.current;
    return { sceneX: (point.x - tx) / k, sceneY: (point.y - ty) / k, vx: point.x, vy: point.y };
  }, []);

  const highlight = useCallback((chosen: Placement | null) => {
    const svg = svgRef.current;
    if (!svg) return;
    const wanted = chosen ? segKey(chosen) : '';
    // 拖动期间每帧都会调用，但吸附目标绝大多数帧不变；未变化直接返回，
    // 不再每帧 querySelectorAll + 全量重写 class。
    if (highlightKeyRef.current === wanted) return;
    highlightKeyRef.current = wanted;
    svg.querySelectorAll<SVGLineElement>('.canvas-edge').forEach((line) => {
      line.setAttribute('class', `canvas-edge exterior${line.dataset.key === wanted ? ' attached' : ''}`);
    });
  }, []);

  const computeSnap = useCallback((sceneX: number, sceneY: number, current: Placement, corner: Edge | null, delta: [number, number]): Placement => {
    const scored = nearbySegments(desktop.segments, desktop.monitors, sceneX, sceneY, SNAP_BAND);
    if (!scored.length) return current;
    let chosen: ScoredSegment = scored[0];
    const other = scored.find((item) => item.segment.edge !== chosen.segment.edge && item.distance <= SNAP_BAND);
    if (other) {
      const segment = resolveCorner(chosen.segment, other.segment, delta, corner);
      chosen = scored.find((item) => item.segment === segment) ?? chosen;
    }
    const { segment } = chosen;
    return {
      monitorHandle: segment.monitorHandle,
      edge: segment.edge,
      spanStart: segment.spanStart,
      spanEnd: segment.spanEnd,
      length: segment.length,
      offset: segmentOffset(segment, sceneX, sceneY),
      scale: current.scale,
      cornerPriority: corner,
    };
  }, [desktop.segments, desktop.monitors]);

  const preview = useCallback((next: Placement | null) => {
    if (!next) return;
    const monitor = monitorForSegment(desktop.monitors, next.monitorHandle);
    if (!monitor) return;
    const rect = tabletRect(next, monitor, tabletSizeRef.current.width, tabletSizeRef.current.height);
    tabletRef.current?.setAttribute('transform', `translate(${rect.left} ${rect.top})`);
    highlight(next);
  }, [desktop.monitors, highlight]);

  const onPointerMove = useCallback((event: React.PointerEvent<SVGSVGElement>) => {
    pendingRef.current = { x: event.clientX, y: event.clientY };
    if (rafRef.current) return;
    rafRef.current = requestAnimationFrame(() => {
      rafRef.current = 0;
      const point = pendingRef.current;
      if (!point) return;
      if (panRef.current) {
        const p = panRef.current;
        viewRef.current = { ...viewRef.current, tx: p.tx + (point.x - p.x), ty: p.ty + (point.y - p.y) };
        viewDirtyRef.current = true;
        applyView();
        return;
      }
      const drag = dragRef.current;
      if (!drag) return;
      const { sceneX, sceneY } = toScene(point.x, point.y);
      if (shiftRef.current && !drag.shiftHandled) {
        const candidates = nearbySegments(desktop.segments, desktop.monitors, sceneX, sceneY, SNAP_BAND);
        const edges = Array.from(new Set(candidates.map((c) => c.segment.edge)));
        if (edges.length) {
          const index = drag.corner ? edges.indexOf(drag.corner) : -1;
          drag.corner = edges[(index + 1) % edges.length] ?? null;
        }
        drag.shiftHandled = true;
      }
      const next = computeSnap(sceneX, sceneY, drag.placement, drag.corner, [sceneX - drag.originX, sceneY - drag.originY]);
      dragRef.current = { ...drag, placement: next };
      preview(next);
    });
  }, [applyView, computeSnap, desktop.monitors, desktop.segments, preview, toScene]);

  const onPointerDown = useCallback((event: React.PointerEvent<SVGSVGElement>) => {
    if (event.button !== 0) return;
    setCtx(null);
    const { sceneX, sceneY } = toScene(event.clientX, event.clientY);
    // 2.5.4：按在**平板本身**（含它的文字/圆点）才拖动设备；按在画布空白处
    // 一律平移画布。旧版把整块 SVG 都当成拖设备，用户只想挪视野点一下空白，
    // 设备就会被吸附到最近的边段上，看起来像「点一下就把安卓设备弄过来了」。
    const target = event.target as Node | null;
    const onTablet = !!target && !!tabletRef.current?.contains(target);
    if (spaceRef.current || !onTablet || !placement) {
      panRef.current = { x: event.clientX, y: event.clientY, tx: viewRef.current.tx, ty: viewRef.current.ty };
      event.currentTarget.setPointerCapture(event.pointerId);
      // 复用 dragging 的 grabbing 光标；平移本身只改 transform，不提交摆位。
      setDragging(true);
      return;
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    dragRef.current = { originX: sceneX, originY: sceneY, start: placement, placement, corner: placement.cornerPriority, shiftHandled: false };
    setDragging(true);
  }, [placement, toScene]);

  const onPointerUp = useCallback((event: React.PointerEvent<SVGSVGElement>) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    panRef.current = null;
    const drag = dragRef.current;
    dragRef.current = null;
    setDragging(false);
    // 只有摆位字段真的变了才提交：单击平板、双击预览旋转、按 Shift 却没松开鼠标都会走到这里，
    // 以前无条件提交会把 layoutDirty 置 true，保存按钮一直亮着（B6-5）。
    if (drag && !samePlacement(drag.start, drag.placement)) onPlacementChange(drag.placement);
  }, [onPlacementChange]);

  const onPointerCancel = useCallback((event: React.PointerEvent<SVGSVGElement>) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    panRef.current = null;
    dragRef.current = null;
    setDragging(false);
    // 系统取消拖拽（失焦/手势等）时丢弃半途吸附结果，把 DOM 预览还原到已提交摆位。
    if (placement) preview(placement);
  }, [placement, preview]);

  const closeCtx = useCallback(() => {
    setCtx(null);
    setCustomOpen(false);
  }, []);

  const setScale = useCallback((next: number) => {
    if (!placement) return;
    onPlacementChange({ ...placement, scale: clampScale(next) });
    setCtx(null);
    setCustomOpen(false);
  }, [placement, onPlacementChange]);

  const applyCustomScale = useCallback(() => {
    const percent = Number.parseFloat(customScale);
    if (Number.isFinite(percent)) {
      setScale(percent / 100);
    } else {
      closeCtx();
    }
  }, [customScale, setScale, closeCtx]);

  const size = tabletSizeRef.current;
  // 标签跟着画出来的尺寸走：双击预览横竖时不会出现「写着竖屏却是横的」。
  const portrait = size.width < size.height;
  const tabletLabel = facts ? `${size.width} × ${size.height}` : '未连接设备';
  // 缩放百分比：0.375 → 37.5%，整数时不带小数点。
  const scalePercent = Math.round((placement?.scale ?? 1) * 1000) / 10;
  // 标签/圆点/描边跟平板足迹一起缩放：50% 的手机上 140px 的字会伸出设备框。
  const uiScale = tablet ? tabletUiScale(tablet, size) : 1;
  const tabletMeta = facts
    ? `${portrait ? '竖屏' : '横屏'} · ${scalePercent}% · 拖动吸附`
    : '连接后显示实际尺寸';

  return (
    <div className="canvas-frame" ref={frameRef}>
      <svg
        ref={svgRef}
        className={`canvas-svg ${dragging ? 'dragging' : ''}`}
        viewBox={`${fit.x} ${fit.y} ${fit.w} ${fit.h}`}
        preserveAspectRatio="xMidYMid meet"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
        onContextMenu={(e) => {
          e.preventDefault();
          const rect = frameRef.current?.getBoundingClientRect();
          setCustomOpen(false);
          // 菜单本身约 200×320（展开自定义输入后更高）：贴着右下角右键时
          // 反方向收一点，否则会被 .canvas-frame 的 overflow:hidden 裁掉。
          const maxLeft = Math.max(0, (rect?.width ?? 800) - 220);
          const maxTop = Math.max(0, (rect?.height ?? 500) - 330);
          setCtx({
            x: Math.min(e.clientX - (rect?.left ?? 0), maxLeft),
            y: Math.min(e.clientY - (rect?.top ?? 0), maxTop),
          });
        }}
      >
        <g ref={viewportRef}>
          {desktop.monitors.map((monitor) => {
            const r = monitor.rect;
            // 文字居中放在屏幕里，跟平板一致；顶左对齐时缩小后挤在角上，看着不像同一套东西。
            const cx = r.left + r.width / 2;
            const cy = r.top + r.height / 2;
            return (
              <g key={monitor.handle}>
                <rect className="canvas-monitor" x={r.left} y={r.top} width={r.width} height={r.height} rx={28} />
                <text className="canvas-monitor-label" x={cx} y={cy - 26} textAnchor="middle">
                  {monitor.name}{monitor.primary ? ' · 主屏' : ''}
                </text>
                <text className="canvas-monitor-meta" x={cx} y={cy + 120} textAnchor="middle">
                  {r.width}×{r.height} · 缩放 {Math.round(monitor.scale * 100)}% · DPI {monitor.dpi}
                </text>
              </g>
            );
          })}

          {desktop.segments.map((segment) => {
            const monitor = monitorForSegment(desktop.monitors, segment.monitorHandle);
            if (!monitor) return null;
            const line = segmentLine(segment, monitor);
            const attached = placement && segKey(placement) === segKey(segment);
            return (
              <line
                key={segKey(segment)}
                data-key={segKey(segment)}
                className={`canvas-edge exterior${attached ? ' attached' : ''}`}
                x1={line.x1} y1={line.y1} x2={line.x2} y2={line.y2}
              />
            );
          })}

          {tablet && placement && (
            <g ref={tabletRef} transform={`translate(${tablet.left} ${tablet.top})`}>
              <rect
                className="canvas-tablet"
                x={0} y={0} width={tablet.width} height={tablet.height} rx={44 * uiScale}
                strokeWidth={14 * uiScale}
                onDoubleClick={(e) => {
                  e.stopPropagation();
                  tabletSizeRef.current = { width: size.height, height: size.width };
                  setSizeNonce((n) => n + 1);
                }}
              />
              <text
                className="canvas-tablet-label"
                x={tablet.width / 2}
                y={tablet.height / 2 - 30 * uiScale}
                style={{ fontSize: 140 * uiScale }}
              >{tabletLabel}</text>
              <text
                className="canvas-tablet-meta"
                x={tablet.width / 2}
                y={tablet.height / 2 + 140 * uiScale}
                style={{ fontSize: 104 * uiScale }}
              >{tabletMeta}</text>
              <circle
                className="canvas-attachment"
                cx={isVertical(placement.edge) ? (placement.edge === 'left' ? tablet.width : 0) : tablet.width / 2}
                cy={isVertical(placement.edge) ? tablet.height / 2 : (placement.edge === 'top' ? tablet.height : 0)}
                r={60 * uiScale}
              />
            </g>
          )}
        </g>
      </svg>

      <div className="canvas-legend">
        <span><i className="legend-swatch" style={{ background: 'var(--border-strong)' }} />显示器</span>
        <span><i className="legend-swatch" style={{ background: 'var(--capturing)' }} />可吸附外轮廓</span>
        <span><i className="legend-swatch" style={{ background: 'var(--accent)' }} />平板</span>
      </div>

      {ctx && (
        <div className="ctx-menu" style={{ left: ctx.x, top: ctx.y }}>
          <div className="sidebar-label" style={{ padding: '6px 10px' }}>缩放</div>
          {SCALE_PRESETS.map(([value, label]) => (
            <button key={value} className="menu-item" onClick={() => setScale(value)}>
              {placement && Math.abs((placement.scale ?? 1) - value) < 1e-6 ? '● ' : '○ '}{label}
            </button>
          ))}
          {customOpen ? (
            <div style={{ display: 'flex', alignItems: 'center', gap: 6, padding: '6px 10px' }}>
              <input
                className="input"
                style={{ width: 64 }}
                autoFocus
                value={customScale}
                inputMode="decimal"
                onChange={(e) => setCustomScale(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') applyCustomScale();
                  if (e.key === 'Escape') closeCtx();
                }}
              />
              <span>%</span>
              <button className="btn btn-ghost" onClick={applyCustomScale}>确定</button>
            </div>
          ) : (
            <button
              className="menu-item"
              onClick={() => {
                setCustomScale(String(Math.round((placement?.scale ?? 1) * 100)));
                setCustomOpen(true);
              }}
            >
              自定义…
            </button>
          )}
          <div className="menu-sep" />
          <button
            className="menu-item"
            title="删除本设备此方向的布局档，回退到全局摆位（只清预览不会保存）"
            disabled={!layoutIdentity(facts)}
            onClick={() => {
              closeCtx();
              const identity = layoutIdentity(facts);
              if (identity) void removeLayout(identity, facts?.orientation || '');
            }}
          >
            移除
          </button>
        </div>
      )}
    </div>
  );
});
