//! 平台端口：核心经由这些 trait 触达平台差异，宿主注入实现（`docs/ARCHITECTURE.md` §5）。

pub mod launcher;
pub mod proxy;
pub mod repository;
