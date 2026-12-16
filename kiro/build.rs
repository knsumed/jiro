//! Embeds the compiled programs (build/programs/*.jx) in kiro's file tree.

use std::{env, fs, path::Path};

fn main() {
    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../build/programs");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<_> = fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|p| p.extension().is_some_and(|x| x == "jx"));
    files.sort();
    let mut list = String::new();
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let name = f.file_name().unwrap().to_str().unwrap();
        let path = f.canonicalize().unwrap();
        list += &format!("    program({name:?}, include_bytes!({path:?})),\n");
    }
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("programs.rs");
    fs::write(out, format!("const PROGRAMS: &[Entry] = &[\n{list}];\n")).unwrap();
}
