//! tabi, the arcane web browser's engine, written for arcane from scratch (no
//! code from Firefox, Chromium, WebKit or any other browser).
//!
//! `no_std` with `alloc`: the same code runs in the tabi program on arcane
//! and in the unit tests on the host. Pipeline: [`url`] and [`http`] fetch
//! bytes, [`html`] builds a [`dom::Dom`], [`css`] gives each node a
//! [`style::Style`], [`layout`] places boxes, [`paint`] draws them with
//! the [`pictures`]; the
//! [`blocker`] decides which requests go out and which elements are hidden.
#![cfg_attr(not(any(test, feature = "std")), no_std)]

extern crate alloc;

pub mod app;
pub mod blocker;
pub mod css;
pub mod dom;
pub mod entities;
pub mod font;
pub mod glass;
pub mod html;
pub mod http;
pub mod layout;
pub mod paint;
pub mod pictures;
pub mod style;
pub mod url;
