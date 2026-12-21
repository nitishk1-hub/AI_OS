//! aivon-host-android: the Android driver layer of AivonOS.
//!
//! Architecture rule (same as desktop): everything platform-specific
//! lives HERE; the bus, capabilities, agent, brain, memory, services and
//! growth are the OS and never change per-platform.
//!
//! This crate defines the Android tool *contracts* and everything that
//! is provable without JNI (parsing, policy mapping, plan shaping).
//! JNI-bound implementations plug in from the Kotlin supervisor over
//! the bus protocol — identical JSON-lines contract to `aivond serve`,
//! so desktop and Android tooling stay one system.
//!
//! Tiers (see platform/android/README.md):
//!   2 = no root: foreground service, device-owner, accessibility
//!   3 = root:   full native supervisor, real exec/fs — the "is the OS" build

pub mod contract;
pub mod device;
pub mod media;
pub mod bootimg;

pub use contract::BridgeMsg;
pub use device::{DevicePolicy, Tier};
pub use media::{Persona, Tone};
pub use bootimg::{AndroidBootTool, BootImageInfo};