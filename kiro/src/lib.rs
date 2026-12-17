//! kiro — the jiro micro-kernel (M0 scaffold).
#![cfg_attr(not(test), no_std)]

pub mod account;
pub mod appearance;
pub mod bootinfo;
pub mod clock;
pub mod crypto;
pub mod desktop;
pub mod esp;
pub mod fs;
pub mod gfx;
pub mod image;
pub mod install;
pub mod installer;
pub mod jfetch;
pub mod jsh;
pub mod jyu;
pub mod keyboard;
pub mod keymap;
pub mod linux;
pub mod login;
pub mod mbr;
pub mod memory;
pub mod mixer;
pub mod mouse;
pub mod net;
pub mod region;
pub mod screen;
pub mod services;
pub mod settings;
pub mod sha256;
pub mod taskbar;
pub mod tls;
pub mod tasks;
pub mod usb;
pub mod wl;
pub mod x509;
