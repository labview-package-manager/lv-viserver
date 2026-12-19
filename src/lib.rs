//! A minimal VI Server client.
//!
//! LabVIEW's VI Server speaks an undocumented TCP protocol. We deliberately
//! implement only the smallest useful part of it: five opcodes (hello, resolve
//! a VI path to a reference, call it, release it, goodbye) plus a handful of
//! VI-class method ids — run, save, set and read front-panel values — and
//! reading VI properties. That is enough to drive a VI by control name, which
//! is how lvpm talks to the VIs that do the real work.
//!
//! That restraint is the whole point. Method ids (`Save:Instrument` is 1002,
//! `Run VI` is 1003, and so on) are internal enum values with no compatibility
//! promise, and they sit in a table that is ordered but not dense, so they
//! cannot even be derived — only observed. Anything built on them needs
//! re-validating against every LabVIEW release; see lvpm's
//! [`docs/vi-server-protocol.md`](https://github.com/labview-package-manager/lvpm/blob/main/docs/vi-server-protocol.md)
//! for how. Everything beyond these primitives belongs in LabVIEW VIs written
//! against the public, documented VI Server API, which NI does keep stable.
//!
//! This crate is the wire only: it takes a port and a path. Finding which
//! LabVIEW to talk to, and starting it, is the caller's job (in lvpm,
//! `lvpm-core`'s `viserver` module).
//!
//! Wire format, big-endian, confirmed against LabVIEW's own `Server:Logging
//! Enabled` output and loopback captures of both directions:
//!
//! ```text
//! +0  u32 err      +4  u32 opcode      +8  u32 uID      +12 u32 len      then payload
//! ```
//!
//! Replies pair to requests by `uID`. `ReleaseRef` is fire-and-forget — LabVIEW
//! sends nothing back, so we must not block waiting for it.

mod connection;
mod flatten;
mod method;
pub mod path;
mod property;
#[cfg(test)]
mod tests;
mod value;

pub use connection::{Connection, Message, VIRef, ViError, error_code};
pub use flatten::TD_PATH;
pub use method::{CtrlValGet, CtrlValGetAll, CtrlValSet, Method, RunVi, SaveInstrument};
pub use property::ExecState;
pub use value::LvValue;
