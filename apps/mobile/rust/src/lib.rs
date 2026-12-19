//! PCphonic phone engine: AAudio microphone capture, UDP sender and clock-sync responder,
//! exposed to the Kotlin shell through UniFFI (`start`, `stop`, `stats`).
//!
//! Everything except the AAudio stream itself (`capture::android`, `target_os = "android"`)
//! builds and is tested on the host.

uniffi::setup_scaffolding!();

mod api;
mod capture;
mod clock;
mod session;

pub use api::{
    EngineConfig, EngineError, EngineState, EngineStats, InputPreset, start, stats, stop,
};
