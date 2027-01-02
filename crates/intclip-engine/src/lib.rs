#![recursion_limit = "256"]

//! Embeddable Rust engine library and loopback HTTP/SSE host for IntClip.

pub use intclip_core as core;
pub use intclip_hls as hls;

pub mod direct;
pub mod engine;
pub mod postprocess;
pub mod server;
pub mod web;

pub use engine::{
    CliFfmpegMuxerBackend, ENGINE_NAME, ENGINE_VERSION, Engine, EngineLaunchConfig,
};
