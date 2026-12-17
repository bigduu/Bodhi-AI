use std::{env, path::PathBuf, process::Command};
pub fn configure() {
    println!("cargo:rustc-check-cfg=cfg(bodhi_cef)");
    println!("cargo:rustc-check-cfg=cfg(bodhi_cef_fixture)");
    println!("cargo:rerun-if-env-changed=BODHI_NATIVE_CEF");
    println!("cargo:rerun-if-env-changed=BODHI_CEF_FIXTURE");
    if env::var("TARGET").as_deref() != Ok("aarch64-apple-darwin")
        || env::var("BODHI_NATIVE_CEF").as_deref() != Ok("1")
    {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("cef");
    println!("cargo:rerun-if-changed=cef/bridge.mm");
    println!("cargo:rerun-if-changed=cef/drain.h");
    println!("cargo:rerun-if-changed=cef/obj/libcef_dll_wrapper/libcef_dll_wrapper.a");
    let mut build = Command::new("clang++");
    build
        .current_dir(&dir)
        .args([
            "-Icef",
            "-std=c++20",
            "-fno-rtti",
            "-fno-exceptions",
            "-DNDEBUG",
            "-mmacosx-version-min=13.5",
            "-fobjc-arc",
            "-c",
            "bridge.mm",
            "-o",
        ])
        .arg(out.join("bridge.o"));
    if env::var("BODHI_CEF_FIXTURE").as_deref() == Ok("1") {
        assert_eq!(env::var("PROFILE").unwrap(), "debug");
        build.arg("-DBODHI_CEF_TEST");
        println!("cargo:rustc-cfg=bodhi_cef_fixture");
    }
    assert!(
        build.status().unwrap().success(),
        "Run bash src-tauri/cef/prepare.sh first"
    );
    assert!(Command::new("ar")
        .current_dir(&out)
        .args(["rcs", "libbodhi_cef.a", "bridge.o"])
        .status()
        .unwrap()
        .success());
    println!("cargo:rustc-cfg=bodhi_cef");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!(
        "cargo:rustc-link-search=native={}",
        dir.join("obj/libcef_dll_wrapper").display()
    );
    println!("cargo:rustc-link-lib=static=bodhi_cef");
    println!("cargo:rustc-link-lib=static=cef_dll_wrapper");
    println!("cargo:rustc-link-lib=c++");
}
