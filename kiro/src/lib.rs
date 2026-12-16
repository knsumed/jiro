//! kiro — the jiro micro-kernel (M0 scaffold).
#![cfg_attr(not(test), no_std)]

pub mod fs;
pub mod jsh;
pub mod jyu;
pub mod keyboard;
pub mod memory;
pub mod mixer;
pub mod screen;
pub mod services;
pub mod tasks;
