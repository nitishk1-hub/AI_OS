//! aivon-core: the OS-independent heart of AivonOS.
//!
//! Everything here must compile without any host-OS assumptions:
//! the tool bus, capability policy, and audit log are pure logic.
//! Platform adapters (like `aivon-host-linux`) plug tools INTO the bus.
//! If the Linux layer is later replaced by a microkernel, this crate
//! and everything above it survives untouched.

pub mod audit;
pub mod bus;
pub mod error;
pub mod hardware;
pub mod legal;
pub mod manifest;
pub mod policy;
pub mod preferences;

pub use audit::Audit;
pub use bus::{Invocation, Receipt, Tool, ToolBus};
pub use error::ToolError;
pub use manifest::{Capability, ToolManifest};
pub use policy::Policy;

/// Truncate a string to `max` bytes without splitting UTF-8 sequences.
pub fn clip(mut s: String, max: usize) -> String {
    if s.len() <= max {
        return s;
    }
    let mut i = max;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    s.truncate(i);
    s.push('…');
    s
}
