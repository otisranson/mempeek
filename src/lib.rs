//! memscope: watch a Linux process's virtual address space in real time.
//!
//! The server reads `/proc/<pid>/smaps` and serves the parsed layout as JSON,
//! as a Server-Sent Events stream, and as a browser visualization.

pub mod api;
pub mod procfs;

pub use api::{AppState, router};
