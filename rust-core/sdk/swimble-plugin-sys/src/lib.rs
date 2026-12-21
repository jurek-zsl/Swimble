//! Raw bindings for writing Mumble and Swimble plugins in Rust.
//!
//! * [`mumble`] — Mumble's `MumblePlugin.h` (plugin API 1.0/1.2): versions,
//!   error codes, the `MumbleAPI_v_1_x` tables and every export signature.
//! * [`swimble`] — `swimble_plugin.h`, the Swimble Extension ABI v1: the
//!   host/plugin tables, events, capabilities and every service vtable.
//!
//! Both modules are `#[repr(C)]` copies of the mirrors the Swimble host
//! itself uses, and `tests/layout.rs` checks them against the C headers with
//! a C compiler. Everything is re-exported at the crate root.
//!
//! Nothing here is safe to call on its own; use the `swimble-plugin` crate for
//! a safe wrapper and the `export_swimble_plugin!` macro.

pub mod mumble;
pub mod swimble;

pub use mumble::*;
pub use swimble::*;
