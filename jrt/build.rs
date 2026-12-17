//! Puts the linker script where the linker of every program looks for
//! it: programs link with `-T jrt.ld` (see apps/.cargo/config.toml).

fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::copy("link.ld", format!("{out}/jrt.ld")).unwrap();
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rerun-if-changed=link.ld");
}
