//! Package exactly the declared source files so a static driver can reproduce itself.
use std::{env, fs, io::Write, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=FORGE_SOURCES");
    let Ok(paths) = env::var("FORGE_SOURCES") else {
        // Cargo is used only for the development stage-zero driver.
        return;
    };
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let mut out =
        fs::File::create(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("sources.rs"))
            .unwrap();
    writeln!(out, "&[").unwrap();
    for path in paths.lines() {
        let file = root.parent().unwrap().join(path);
        println!("cargo:rerun-if-changed={}", file.display());
        let text = fs::read_to_string(file).unwrap_or_else(|e| panic!("{path}: {e}"));
        writeln!(out, "({path:?}, {text:?}),").unwrap();
    }
    writeln!(out, "]").unwrap();
}
