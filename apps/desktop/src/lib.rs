//! `pcphonic_desktop`: the PC side of PCphonic as a library.
//!
//! Receives the phone's microphone over the secure connection, cleans it with the voice chain
//! and plays it into VB-CABLE ("CABLE Input") so Discord can use "CABLE Output" as its
//! microphone. [`start`] runs the whole receiver in-process and returns a [`ReceiverHandle`];
//! the console tool (`src/main.rs`) and the desktop app are both clients of it.
//!
//! The other modules are the console tool's commands (`pair`, `phones`, `measure`, ...) and the
//! pieces the receiver is made of; they are public for `main.rs`, not as a stable API.
//! See `docs/superpowers/specs/2026-12-19-desktop-app-design.md` §6.

pub mod cable;
pub mod cli;
pub mod clock;
pub mod devices;
pub mod health;
pub mod identity_store;
pub mod instance;
pub mod listen;
pub mod measure;
pub mod net;
pub mod netif;
pub mod paths;
pub mod phones;
pub mod phones_table;
pub mod pose;
pub mod qr;
pub mod receiver;
pub mod report;
pub mod route;
pub mod run;
pub mod secure_store;
pub mod soak;
pub mod view;
pub mod voice;
pub mod voice_file;

pub use cli::RunArgs;
pub use instance::ALREADY_RUNNING;
pub use paths::DataDir;
pub use pose::{PhoneShapeInfo, PoseReading, shape_for};
pub use receiver::{
    Connection, Liveness, Numbers, OutputChoice, PhoneEntry, PhoneKey, Position, PositionChoice,
    ReceiverConfig, ReceiverHandle, Route, UiSnapshot, position_of, start,
};
pub use route::{bars, route_of};
pub use view::{ConsoleView, Hint, PairingView};
