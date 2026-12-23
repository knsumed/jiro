//! The bus of the Linux programs that are not kept apart, at
//! /jiro/run/bus: kiro starts it, and says when nobody needs it any more.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;

jrt::entry!(main);

fn main(_: &str) -> i64 {
    desk::serve::serve(&desk::serve::App { id: String::new(), root: None, questions: "/jiro/run/ask-".into(), net: true });
    0
}
