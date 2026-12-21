//! aivon-host-linux: the driver layer of AivonOS.
//!
//! Every tool here knows about Linux. Nothing above this crate does.
//!
//! When the microkernel (Path B) lands, this crate is rewritten to talk
//! to the new kernel and everything else keeps working.

pub mod screen;
pub mod exec;
pub mod fs;
pub mod sandbox;
pub mod sys;
pub mod web;
pub mod pkg;

pub use exec::ExecTool;
pub use fs::FsTool;
pub use sandbox::SandboxTier;
pub use sys::SysInfoTool;
pub use screen::ScreenTool;
pub use web::WebTool;
pub use pkg::{PkgTool, PkgConfig};