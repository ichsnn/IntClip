//! Composition root for the Rust engine and its loopback HTTP host.

pub use intclip_core as core;
pub use intclip_hls as hls;

pub const ENGINE_NAME: &str = "IntClip Rust Engine";
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
