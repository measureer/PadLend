//! UHID 报文构造（对应 `tablet/uhid.py`，设计文档 9.3 / 9.4 / 6.7.2）。
//!
//! 两种设备、两种定长报告：
//!
//! * **鼠标**：4 字节 `[buttons, dx, dy, wheel]`，位移/滚轮有符号 `-127..127`。
//! * **键盘**：8 字节 `[modifier, 0x00, k1..k6]`，**全量状态**而不是增量。
//!
//! 键盘报告必须是"当前所有按下的键 + 修饰位"的快照，否则平板侧会粘键（6.7.2）。
//! 超过 6 键（6KRO 上限）按"先按优先"：第 7 个键被忽略，直到有键释放。
//!
//! 本模块纯计算、import 无副作用（Python 侧只 import `logging`，Rust 侧不写日志）。
//!
//! 常量出处：Python 把它们放在 `constants.py`。Rust 版分两半：
//! 报告布局（尺寸/槽数/修饰位）以本模块为唯一家；设备标识与描述符（id、
//! vendor/product、名字、descriptor）以 `constants.rs` 为唯一家，本模块只
//! re-export 旧路径。2.8.0 之前两边各有一份逐字节相同的副本，而线上
//! `uhid_create` 用的是 constants.rs 那份——改这里的副本单测全绿、真机毫无变化。

// ---------------------------------------------------------------------------
// HID 报告布局（Python: constants.py 9.3 / 9.4）
// ---------------------------------------------------------------------------

/// 鼠标报告字节数（9.3）。
pub const MOUSE_REPORT_SIZE: usize = 4;
/// 键盘报告字节数（9.3）。
pub const KEYBOARD_REPORT_SIZE: usize = 8;
/// 6KRO 报告最多容纳的键数（修饰键走位图，不占槽位）。
pub const KEYBOARD_KRO: usize = 6;
// 单报文位移上限 HID_CLAMP 的唯一家在 constants.rs（127，附录 A.2），
// 本模块通过下面的 re-export 拿到它。

/// 键盘报告字节 0：左 Ctrl（6.7.2）。
pub const MOD_LEFT_CTRL: u8 = 0x01;
/// 键盘报告字节 0：左 Shift（6.7.2）。
pub const MOD_LEFT_SHIFT: u8 = 0x02;
/// 键盘报告字节 0：左 Alt（6.7.2）。
pub const MOD_LEFT_ALT: u8 = 0x04;
/// 键盘报告字节 0：左 Win/GUI（6.7.2）。
pub const MOD_LEFT_GUI: u8 = 0x08;
/// 键盘报告字节 0：右 Ctrl（6.7.2）。
pub const MOD_RIGHT_CTRL: u8 = 0x10;
/// 键盘报告字节 0：右 Shift（6.7.2）。
pub const MOD_RIGHT_SHIFT: u8 = 0x20;
/// 键盘报告字节 0：右 Alt（6.7.2）。
pub const MOD_RIGHT_ALT: u8 = 0x40;
/// 键盘报告字节 0：右 Win/GUI（6.7.2）。
pub const MOD_RIGHT_GUI: u8 = 0x80;

// ---------------------------------------------------------------------------
// 错误（Python 抛 ValueError）
// ---------------------------------------------------------------------------

/// UHID 报告构造错误；对应 Python 的 `ValueError`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UhidError {
    /// HID usage 必须是 1..=255（0 表示"空槽"，由调用方跳过）。
    #[error("HID usage 超出 1..255: {0}")]
    UsageOutOfRange(i32),
}

// ---------------------------------------------------------------------------
// 鼠标 / 键盘报告
// ---------------------------------------------------------------------------

/// 把有符号量夹到 `-limit..=limit`（Python 的 `_clamp_signed`）。
fn clamp_signed(value: i32, limit: i32) -> i32 {
    let high = if limit < 0 { -limit } else { limit };
    let low = -high;
    if value < low {
        low
    } else if value > high {
        high
    } else {
        value
    }
}

/// 4 字节鼠标报告（9.3）。
///
/// `dx`/`dy`/`wheel` 先夹到 `±HID_CLAMP`（描述符 Logical Max = 127），
/// 再按补码编码（`value & 0xFF`）。按键位图只保留低 5 位。
pub fn mouse_report(buttons: i32, dx: i32, dy: i32, wheel: i32) -> [u8; MOUSE_REPORT_SIZE] {
    [
        (buttons & 0x1F) as u8,
        (clamp_signed(dx, HID_CLAMP) & 0xFF) as u8,
        (clamp_signed(dy, HID_CLAMP) & 0xFF) as u8,
        (clamp_signed(wheel, HID_CLAMP) & 0xFF) as u8,
    ]
}

/// 全零报告 = 所有键/修饰释放（防粘键的收尾）。
pub fn all_released_report() -> [u8; KEYBOARD_REPORT_SIZE] {
    [0u8; KEYBOARD_REPORT_SIZE]
}

/// 按"先按优先"排好槽位，拼出 8 字节报告。
///
/// 只做定长组装、不做校验；`kept` 的长度与取值范围由调用方保证。
fn assemble_report(modifier: u8, kept: &[u8]) -> [u8; KEYBOARD_REPORT_SIZE] {
    let mut report = [0u8; KEYBOARD_REPORT_SIZE];
    report[0] = modifier;
    // 字节 1 保留 0x00；字节 2..7 依次是当前按下的 usage，未用填 0x00。
    for (slot, &usage) in kept.iter().take(KEYBOARD_KRO).enumerate() {
        report[2 + slot] = usage;
    }
    report
}

/// 8 字节键盘报告（9.3）。
///
/// * 字节 0：修饰位图（低 8 位）
/// * 字节 1：保留 `0x00`
/// * 字节 2–7：当前按下的 HID usage，按传入顺序（先按优先），未用填 `0x00`
///
/// `usage == 0` 被跳过（空槽）；usage 不在 1..=255 时返回
/// [`UhidError::UsageOutOfRange`]（Python 抛 `ValueError`）；重复 usage 去重；
/// 第 7 个及以后的键直接丢弃（6KRO 上限，先按优先；Python 在这条路径打 debug
/// 日志，Rust 不写日志）。
pub fn keyboard_report<U>(modifier: i32, usages: &[U]) -> Result<[u8; KEYBOARD_REPORT_SIZE], UhidError>
where
    U: Copy + Into<i64>,
{
    let mut kept: Vec<u8> = Vec::with_capacity(KEYBOARD_KRO);
    for usage in usages {
        let value = (*usage).into();
        if value == 0 {
            continue;
        }
        if !(1..=0xFF).contains(&value) {
            return Err(UhidError::UsageOutOfRange(value as i32));
        }
        let value = value as u8;
        if kept.contains(&value) {
            continue;
        }
        if kept.len() >= KEYBOARD_KRO {
            // 6KRO 已满，忽略（先按优先）。
            continue;
        }
        kept.push(value);
    }
    Ok(assemble_report((modifier & 0xFF) as u8, &kept))
}

// ---------------------------------------------------------------------------
// 设备标识 / 描述符：唯一家是 constants.rs
// ---------------------------------------------------------------------------
//
// 2.8.0 之前这里有一份与 constants.rs 逐字节相同的副本（模块头注释还写反了
// 方向：说 constants.rs 的副本已删，实际两份都在）。线上 `uhid_create` 一直用
// constants 那份，于是「改这里的副本 → 单测全绿、真机毫无变化」——两份常量的
// 最坏形态。现在只 re-export，`uhid::HID_*` 这个旧路径对测试与调用方继续有效。
pub use crate::constants::{
    HID_CLAMP, HID_KEYBOARD_DESCRIPTOR, HID_KEYBOARD_NAME, HID_KEYBOARD_PRODUCT_ID,
    HID_MOUSE_DESCRIPTOR, HID_MOUSE_NAME, HID_MOUSE_PRODUCT_ID, HID_VENDOR_ID, UHID_KEYBOARD_ID,
    UHID_MOUSE_ID,
};

// ---------------------------------------------------------------------------
// 单测：逐条对应 tests/test_protocol.py 的 UHID 部分
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- 鼠标报告 ----------------------------------------------------------

    #[test]
    fn mouse_report_is_four_bytes() {
        assert_eq!(mouse_report(0, 0, 0, 0), [0x00, 0x00, 0x00, 0x00]);
        assert_eq!(mouse_report(0, 0, 0, 0).len(), MOUSE_REPORT_SIZE);
    }

    #[test]
    fn mouse_report_encodes_signed_values_as_twos_complement() {
        // -1 按补码编码成 0xFF
        assert_eq!(mouse_report(0x01, -1, 0, 0), [0x01, 0xff, 0x00, 0x00]);
        assert_eq!(mouse_report(0, 0, -1, 0), [0x00, 0x00, 0xff, 0x00]);
        assert_eq!(mouse_report(0, 0, 0, -1), [0x00, 0x00, 0x00, 0xff]);
    }

    #[test]
    fn mouse_report_clamps_to_hid_range() {
        assert_eq!(mouse_report(0, 200, 0, 0), [0x00, 0x7f, 0x00, 0x00]);
        assert_eq!(mouse_report(0, -200, 0, 0), [0x00, 0x81, 0x00, 0x00]);
        assert_eq!(
            mouse_report(0, HID_CLAMP, HID_CLAMP, HID_CLAMP),
            [0x00, 0x7f, 0x7f, 0x7f]
        );
        // 边界：正好 -127，不被夹但按补码是 0x81
        assert_eq!(mouse_report(0, -HID_CLAMP, 0, 0), [0x00, 0x81, 0x00, 0x00]);
    }

    #[test]
    fn mouse_report_keeps_only_low_five_button_bits() {
        // 9.3：按键位只保留低 5 位
        assert_eq!(mouse_report(0xFF, 0, 0, 0), [0x1f, 0x00, 0x00, 0x00]);
        // tests/test_session_mouse.py：Raw Input 的高位标志不得漏进报告
        assert_eq!(mouse_report(0x0400, 0, 0, 0)[0], 0);
        assert_eq!(mouse_report(0x01, 0, 0, 0)[0], 0x01);
    }

    #[test]
    fn clamp_signed_respects_explicit_limit() {
        assert_eq!(clamp_signed(200, 127), 127);
        assert_eq!(clamp_signed(-200, 127), -127);
        assert_eq!(clamp_signed(7, 127), 7);
        assert_eq!(clamp_signed(9, 3), 3);
        assert_eq!(clamp_signed(-9, 3), -3);
    }

    // -- 键盘报告 ----------------------------------------------------------

    #[test]
    fn all_released_report_is_eight_zero_bytes() {
        assert_eq!(all_released_report().len(), KEYBOARD_REPORT_SIZE);
        assert_eq!(all_released_report(), [0u8; 8]);
    }

    #[test]
    fn keyboard_report_layout_matches_golden() {
        let empty: [i32; 0] = [];
        assert_eq!(keyboard_report(0, &empty).unwrap(), [0u8; 8]);
        assert_eq!(
            keyboard_report(0x02, &[0x04, 0x05]).unwrap(),
            [0x02, 0x00, 0x04, 0x05, 0, 0, 0, 0]
        );
        // 修饰位只保留低 8 位
        assert_eq!(keyboard_report(0x1FF, &empty).unwrap()[0], 0xFF);
    }

    #[test]
    fn keyboard_report_6kro_first_pressed_wins() {
        let packet = keyboard_report(0, &[1, 2, 3, 4, 5, 6, 7]).unwrap();
        assert_eq!(packet.len(), 8);
        // 第 7 个键被丢弃
        assert_eq!(packet, [0, 0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn keyboard_report_dedupes_and_skips_zero() {
        assert_eq!(
            keyboard_report(0, &[0x04, 0x04, 0x00, 0x05]).unwrap(),
            [0, 0, 0x04, 0x05, 0, 0, 0, 0]
        );
    }

    #[test]
    fn keyboard_report_rejects_out_of_range_usage() {
        assert_eq!(
            keyboard_report(0, &[256]).unwrap_err(),
            UhidError::UsageOutOfRange(256)
        );
        assert_eq!(
            keyboard_report(0, &[-1]).unwrap_err(),
            UhidError::UsageOutOfRange(-1)
        );
        // 校验发生在"满槽"之前：6KRO 满了也不许静默吞掉越界值
        assert_eq!(
            keyboard_report(0, &[1, 2, 3, 4, 5, 6, 0x100]).unwrap_err(),
            UhidError::UsageOutOfRange(0x100)
        );
    }

    // -- 描述符 ------------------------------------------------------------

    #[test]
    fn descriptors_and_names_match_python_lengths() {
        // 附录 A：UHID_CREATE 的 descLen 是 u16，长度断言锁住逐字节搬运
        assert_eq!(HID_MOUSE_DESCRIPTOR.len(), 62);
        assert_eq!(HID_KEYBOARD_DESCRIPTOR.len(), 45);
        // 唯一来源断言：uhid 的名字就是 constants.rs 的那一份（re-export），
        // 谁再把字面量抄回来，这条会先暴露。
        assert_eq!(HID_MOUSE_NAME, crate::constants::HID_MOUSE_NAME);
        assert_eq!(HID_KEYBOARD_NAME, crate::constants::HID_KEYBOARD_NAME);
        assert_eq!(HID_MOUSE_NAME.len(), 13);
        assert_eq!(HID_KEYBOARD_NAME.len(), 16);
        assert_eq!(HID_MOUSE_NAME, b"PadLend Mouse");
        assert_eq!(HID_KEYBOARD_NAME, b"PadLend Keyboard");
        // 鼠标描述符尾部两个 C0（collection end）不能少
        assert_eq!(&HID_MOUSE_DESCRIPTOR[60..], &[0xC0, 0xC0]);
        assert_eq!(HID_KEYBOARD_DESCRIPTOR[44], 0xC0);
    }
}
