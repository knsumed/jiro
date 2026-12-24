//! `run flat ...`: see the library, which `store` uses too.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
jrt::entry!(flat::main);

#[cfg(test)]
fn main() {}
