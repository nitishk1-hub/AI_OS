//! aivon-growth: the body of the OS can rebuild itself while running.
//!
//! Mental model
//! ------------
//!   soul   = aivon-agent + aivon-brain (reasoning, in-process)
//!   body   = aivond + bus + capability kernel logic
//!   organs = add-ons: small compiled Rust programs the bus calls as
//!            tools, and services: declarative tool-call plans.
//!
//! This crate provides:
//!   * propose -> build -> health-test -> (auto|admin)-approve -> hot-register
//!   * self-healing: failure counters, quarantine, auto-rollback to last
//!     known-good binary, all audited
//!   * reflection: daily-activity mining of the audit journal into
//!     lessons/preferences in memory, and candidate services
//!
//! Add-ons are pure transforms in v6: they receive one JSON line on
//! stdin, emit one JSON line on stdout, run sandboxed (env_clear,
//! rlimits, timeout). They are NOT bus clients — the capability kernel
//! stays the only path to the outside. (brokered add-on bus access is a
//! roadmap item.)

pub mod ingest;
pub mod model;
pub mod pipeline;
pub mod reflect;
pub mod runner;
pub mod tool;

pub use ingest::{App, AppTool, Ingestor, detect_stack};
pub use model::{Addon, AddonState};
pub use pipeline::{run_once, GrowthStore};
pub use reflect::{reflect, ReflectReport};
pub use runner::{AddonCallTool, HEAL_AFTER};
pub use tool::GrowthTool;
