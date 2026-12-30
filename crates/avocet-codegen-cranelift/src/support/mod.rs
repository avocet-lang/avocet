//! Shared codegen helper modules used by both JIT and AOT backends.

pub(crate) mod c_abi;
pub(crate) mod contracts;
pub(crate) mod core;
pub(crate) mod cow;
pub mod ffi;
pub(crate) mod json;
pub(crate) mod ownership;
pub(crate) mod par;
pub(crate) mod project;
pub(crate) mod py;
pub(crate) mod sys;
pub(crate) mod task;
pub(crate) mod trap_sites;
pub(crate) mod unused_loads;
pub(crate) mod values;
