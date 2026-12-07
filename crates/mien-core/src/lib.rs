//! Mien 共享核心：桌面宿主与服务端宿主共用的领域层。
//!
//! 边界见 `docs/ARCHITECTURE.md` §4–5：核心不依赖 Tauri、axum 或具体数据库驱动，
//! 平台差异通过 [`ports`] 中的 trait 注入。

pub mod domain;
pub mod error;
pub mod fingerprint;
pub mod kernel;
pub mod network;
pub mod ports;
pub mod proxy;
pub mod runtime;
pub mod secrets;
pub mod storage;

pub use error::{CoreError, ErrorCode};
