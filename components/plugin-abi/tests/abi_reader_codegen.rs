// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plugin library links this crate. Compiled on its own, the crate must not
//! contain the marker reader's search string: MinGW exports every public
//! symbol of a DLL, so an unused copy of the reader would leave a second
//! `drasi-plugin-abi=` in every Windows plugin, and the reader would refuse
//! the plugin as carrying two markers.

use std::{fs, path::Path, process::Command, time::SystemTime};

#[test]
fn an_unused_marker_reader_leaves_no_search_string() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("drasi-abi-codegen-{}-{nonce}", std::process::id()));
    fs::create_dir(&directory).expect("create codegen directory");
    let object = directory.join("plugin-abi.o");
    let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args([
            "--edition=2021",
            "--crate-name=drasi_plugin_abi",
            "--crate-type=rlib",
            "--emit=obj",
            "-C",
            "opt-level=3",
        ])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))
        .arg("-o")
        .arg(&object)
        .output()
        .expect("compile the plugin ABI crate");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let binary = fs::read(&object).expect("read the compiled object");
    fs::remove_dir_all(&directory).expect("remove the codegen directory");

    let prefix = drasi_plugin_abi::ABI_VERSION_MARKER_PREFIX;
    assert!(
        !binary.windows(prefix.len()).any(|window| window == prefix),
        "an unused marker reader must not leave a search string that MinGW keeps as a second marker"
    );
}
