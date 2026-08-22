#![cfg(target_os = "linux")]

pub mod cli;
pub mod daemon;
pub mod ddc;
pub mod discovery;
pub mod edid;
pub mod ipc;
pub mod state;

pub const MIN_COMMAND_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);
