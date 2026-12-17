import { describe, expect, it, vi } from 'vitest';
import { attachViewModifiers, isEditableTarget } from '../features/layout/viewModifiers';

function keydown(key: string, target: EventTarget = window, init: KeyboardEventInit = {}): KeyboardEvent {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  // 从目标元素派发：监听器在 window 上，事件冒泡上来时 event.target 才是那个输入框。
  target.dispatchEvent(event);
  return event;
}

describe('B6-4 画布修饰键', () => {
  it('窗口失焦时复位 Space/Shift（Alt+Tab 回来不会卡在平移模式）', () => {
    const space = { current: false };
    const shift = { current: false };
    const detach = attachViewModifiers(space, shift, () => undefined);

    keydown(' ');
    keydown('Shift');
    expect(space.current).toBe(true);
    expect(shift.current).toBe(true);

    window.dispatchEvent(new Event('blur'));
    expect(space.current).toBe(false);
    expect(shift.current).toBe(false);
    detach();
  });

  it('焦点在输入控件里时不把空格当画布快捷键', () => {
    const space = { current: false };
    const shift = { current: false };
    const detach = attachViewModifiers(space, shift, () => undefined);
    const input = document.createElement('input');
    document.body.appendChild(input);

    keydown(' ', input);
    keydown('Shift', input);

    expect(space.current).toBe(false);
    expect(shift.current).toBe(false);
    expect(isEditableTarget(input)).toBe(true);
    expect(isEditableTarget(document.createElement('div'))).toBe(false);
    detach();
    input.remove();
  });

  it('Ctrl+0 复位视野并阻止浏览器默认缩放', () => {
    const onFit = vi.fn();
    const detach = attachViewModifiers({ current: false }, { current: false }, onFit);
    const event = new KeyboardEvent('keydown', { key: '0', ctrlKey: true, cancelable: true, bubbles: true });
    window.dispatchEvent(event);
    expect(onFit).toHaveBeenCalledTimes(1);
    expect(event.defaultPrevented).toBe(true);
    detach();
  });

  it('解绑后不再响应按键', () => {
    const space = { current: false };
    const detach = attachViewModifiers(space, { current: false }, () => undefined);
    detach();
    keydown(' ');
    expect(space.current).toBe(false);
  });

  it('Space 阻止默认滚动，但焦点在按钮上时让给按钮的点击动作', () => {
    const space = { current: false };
    const detach = attachViewModifiers(space, { current: false }, () => undefined);
    const onWindow = keydown(' ');
    expect(space.current).toBe(true);
    expect(onWindow.defaultPrevented).toBe(true);

    space.current = false;
    const button = document.createElement('button');
    document.body.appendChild(button);
    const onButton = keydown(' ', button);
    expect(space.current).toBe(false);
    expect(onButton.defaultPrevented).toBe(false);
    button.remove();
    detach();
  });
});
