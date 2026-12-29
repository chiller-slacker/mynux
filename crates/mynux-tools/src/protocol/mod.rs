//! 协议分帧公共实现。

pub mod frame;

pub use frame::{read_frame, write_frame};
