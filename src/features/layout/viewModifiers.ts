/** 画布的「按住修饰键」处理：Space 平移、Shift 换角、Ctrl+0 复位视野。
 *
 * 单独成文件是为了能测：修饰键状态是 ref，直接埋在组件 effect 里没法断言，
 * 而这里最容易出错的恰恰是「什么时候复位」。
 */

export interface BoolRef {
  current: boolean;
}

/** 焦点在输入控件里时不能把按键当画布快捷键：否则在数值框里敲空格，
 *  既输入了空格又切到平移模式，松手前画布一直是抓手（B6-4）。 */
export function isEditableTarget(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  if (!element || typeof element.tagName !== 'string') return false;
  const tag = element.tagName.toLowerCase();
  return tag === 'input' || tag === 'textarea' || tag === 'select' || element.isContentEditable === true;
}

/** 焦点在按钮/链接等可激活元素上时，Space 属于该元素的默认动作（点击），不能拿去平移画布。 */
function isActivatableTarget(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  if (!element || typeof element.tagName !== 'string') return false;
  const tag = element.tagName.toLowerCase();
  return tag === 'button' || tag === 'a' || tag === 'summary' || element.getAttribute('role') === 'button';
}

/** 注册 Space/Shift/Ctrl+0。返回解绑函数。
 *
 * 为什么必须监听 window blur：Space 是按住的修饰键，按下时置位、keyup 时复位。
 * Alt+Tab 切走再回来时 keyup 落在别的窗口里，画布会永久停在平移模式（B6-4）。 */
export function attachViewModifiers(space: BoolRef, shift: BoolRef, onFit: () => void): () => void {
  const onKeyDown = (event: KeyboardEvent) => {
    if (isEditableTarget(event.target)) return;
    if (event.key === ' ') {
      if (isActivatableTarget(event.target)) return;
      event.preventDefault();
      space.current = true;
    }
    if (event.key === 'Shift') shift.current = true;
    if (event.ctrlKey && event.key === '0') {
      event.preventDefault();
      onFit();
    }
  };
  const onKeyUp = (event: KeyboardEvent) => {
    if (event.key === ' ') space.current = false;
    if (event.key === 'Shift') shift.current = false;
  };
  const onBlur = () => {
    space.current = false;
    shift.current = false;
  };
  window.addEventListener('keydown', onKeyDown);
  window.addEventListener('keyup', onKeyUp);
  window.addEventListener('blur', onBlur);
  return () => {
    window.removeEventListener('keydown', onKeyDown);
    window.removeEventListener('keyup', onKeyUp);
    window.removeEventListener('blur', onBlur);
  };
}
