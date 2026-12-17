//! Check the archive selected by cef-dll-sys before linking the shell.
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::var_os("DEP_CEF_DLL_WRAPPER_CEF_DIR").expect("Missing CEF build metadata"));
    println!("cargo::rerun-if-env-changed=CEF_PATH");
    for asset in [
        "libcef.so",
        "resources.pak",
        "chrome_100_percent.pak",
        "chrome_200_percent.pak",
        "icudtl.dat",
        "v8_context_snapshot.bin",
        "locales/en-US.pak",
        "archive.json",
    ] {
        let path = dir.join(asset);
        assert!(
            path.is_file(),
            "Missing {}. Restore the CEF distribution or unset CEF_PATH and rebuild.",
            path.display()
        );
        println!("cargo::rerun-if-changed={}", path.display());
    }
    let metadata = std::fs::read_to_string(dir.join("archive.json")).unwrap();
    assert!(
        metadata.contains("cef_binary_154.0.34+"),
        "Expected CEF 154.0.34 in {}. Unset CEF_PATH for the stock build.",
        dir.display()
    );
    println!("cargo:rustc-env=UNIBROW_CEF_DIR={}", dir.display());
    println!("cargo::metadata=DIR={}", dir.display());
}
