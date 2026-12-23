//! Use the same relocatable layout for Cargo and installed builds. Cargo's
//! OUT_DIR depth varies by version, so do not rely on cef-dll-sys's copy.
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(unibrow_gpu)");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let profile = out
        .ancestors()
        .find(|p| p.ends_with("build"))
        .unwrap()
        .parent()
        .unwrap();
    let cef = PathBuf::from(env::var_os("DEP_UNIBROW_CEF_DIR").expect("Missing CEF runtime"));
    let link = profile.join("unibrow-cef");
    if fs::read_link(&link).ok().as_ref() != Some(&cef) {
        assert!(
            !link.exists() || link.is_symlink(),
            "Refusing to overwrite {}",
            link.display()
        );
        let tmp = out.join(format!("cef-{}", std::process::id()));
        std::os::unix::fs::symlink(&cef, &tmp).unwrap();
        fs::rename(tmp, &link).unwrap();
    }
    println!("cargo::rerun-if-env-changed=CEF_PATH");
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/unibrow-cef");
}
