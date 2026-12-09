//! 纯逻辑层（对应 Python 的 core/ 里不依赖 Win32 的部分）。

pub mod adb_devices;
pub mod events;
pub mod geometry;
pub mod metrics;
pub mod net;
pub mod paths;
pub mod ports;
pub mod router;
pub mod state;
