use std::path::Path;

fn main() {
    let vendor = Path::new("vendor");
    embed_windows_resources();
    // Legacy sphlib sources, copied verbatim from triangles_v5/src — the exact
    // C implementations the live chain was built with.
    let sph_sources = [
        "blake.c",
        "bmw.c",
        "groestl.c",
        "skein.c",
        "jh.c",
        "keccak.c",
        "luffa.c",
        "cubehash.c",
        "shavite.c",
        "simd.c",
        "echo.c",
        "hamsi.c",
        "fugue.c",
    ];
    // NOTE: aes_helper.c and hamsi_helper.c are intentionally NOT compiled as
    // standalone TUs — the algorithm sources #include them directly.
    let mut build = cc::Build::new();
    build.include(vendor);
    for src in sph_sources {
        build.file(vendor.join(src));
    }
    build.file(vendor.join("hash9.c"));
    build.flag_if_supported("-O2");
    build.compile("sphlib");

    println!("cargo:rerun-if-changed=vendor");

    // The in-process i2pd bridge is off by default: it is a large C++ build
    // (i2pd plus its daemon layer) and the wallet ships with a supervised
    // i2pd child process instead. Enable with --features embedded-i2p.
    if std::env::var("CARGO_FEATURE_EMBEDDED_I2P").is_ok() {
        build_embedded_i2p();
    }
}

/// Compile native/embedded_i2p and its vendored i2pd, then emit the link
/// directives needed to pull the static archives into this crate.
///
/// The bridge itself is a STATIC library, so its own dependencies must also be
/// listed as link libs in dependency order — otherwise the final link dies on
/// undefined symbols from libi2pd. Order matters: consumers first, then their
/// providers.
fn build_embedded_i2p() {
    let source = Path::new("native/embedded_i2p");
    if !source.join("CMakeLists.txt").exists() {
        println!("cargo:warning=embedded-i2p requested but native/embedded_i2p is missing");
        return;
    }

    let out = std::env::var("OUT_DIR").expect("OUT_DIR set by cargo");
    let dst = cmake::Config::new(source)
        .define("CMAKE_BUILD_TYPE", "Release")
        // The contract test is a C++-side harness; cargo builds its own tests.
        .build_target("tri7_embedded_i2p")
        .out_dir(&out)
        .build();

    let libdir = dst.join("build");
    println!("cargo:rustc-link-search=native={}", libdir.display());

    // i2pd's own archives land in the subdirectory build tree that the
    // bridge's CMakeLists adds via add_subdirectory(... i2pd-build).
    let i2pd_dir = libdir.join("i2pd-build");
    if i2pd_dir.exists() {
        println!("cargo:rustc-link-search=native={}", i2pd_dir.display());
    } else {
        println!(
            "cargo:warning=embedded-i2p: expected i2pd archives at {}, not found",
            i2pd_dir.display()
        );
    }

    // Archive names on disk are lib<name>.a; rustc-link-lib adds the "lib"
    // prefix itself, so the bare name is what goes here.
    println!("cargo:rustc-link-lib=static=tri7_embedded_i2p");
    println!("cargo:rustc-link-lib=static=i2pdclient");
    println!("cargo:rustc-link-lib=static=i2pd");
    println!("cargo:rustc-link-lib=static=i2pdlang");

    // System dependencies of i2pd, in the order the static archives need them.
    println!("cargo:rustc-link-lib=dylib=ssl");
    println!("cargo:rustc-link-lib=dylib=crypto");
    println!("cargo:rustc-link-lib=dylib=z");
    println!("cargo:rustc-link-lib=dylib=dl");
    // i2pd's Daemon_Singleton parses its CLI through Boost.Program_options.
    println!("cargo:rustc-link-lib=dylib=boost_program_options");

    // libstdc++ and the C++ runtime: the bridge is C++ and cargo links with cc.
    if cfg!(target_os = "linux") {
        println!("cargo:rustc-link-lib=dylib=stdc++");
    } else if cfg!(target_os = "macos") {
        println!("cargo:rustc-link-lib=dylib=c++");
    }

    println!("cargo:rerun-if-changed=native/embedded_i2p");
    println!("cargo:rerun-if-changed=vendor/i2pd");
}

// ---- Windows exe branding: triangle icon + version metadata (Sami: proper
// branding — the triangle symbol IS the wallet icon, and the exe carries real
// FileVersion/ProductVersion so the updater and Explorer show it) ----
// NOTE: not #[cfg(windows)] — build.rs compiles for the HOST; the target is
// checked at runtime via CARGO_CFG_WINDOWS, and the winresource dep is
// target-gated in Cargo.toml.
fn embed_windows_resources() {
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let ico = "deploy/windows/assets/triangles.ico";
    if !Path::new(ico).exists() {
        println!("cargo:warning=icon missing, skipping windows resources: {}", ico);
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico);
    res.set("FileDescription", "Cryptographic Triangles Tri7 Wallet");
    res.set("ProductName", "Cryptographic Triangles Tri7");
    res.set("OriginalFilename", "tri7_wallet_gui.exe");
    if let Ok(v) = std::env::var("CARGO_PKG_VERSION") {
        res.set("FileVersion", &format!("{}.0.0", v));
        res.set("ProductVersion", &v);
    }
    if let Err(e) = res.compile() {
        println!("cargo:warning=windows resource embed failed: {}", e);
    }
}
