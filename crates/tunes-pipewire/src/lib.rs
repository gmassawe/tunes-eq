//! PipeWire backend for tunesEQ.
//!
//! Isolates all `unsafe` PipeWire C FFI inside audited modules with documented safety invariants.

pub mod backend;
pub mod filter;
pub mod mailbox;
pub mod router;
