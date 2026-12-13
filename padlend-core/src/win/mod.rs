//! Win32 薄封装。1:1 对应 Python 侧的 `win/` 包。

pub mod buttons;
pub mod desktop;
pub mod dpi;
pub mod double_tap;
pub mod hotkeys;
pub(crate) mod join;
pub mod keyboard_hook;
pub mod mask;
pub mod power;
pub mod process;
pub mod rawinput;
