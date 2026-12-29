fn main() {
    // Android has no system FFmpeg/TagLib: android/build-native.sh builds static ones
    let android = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android");
    if android {
        cc::Build::new().file("native/aaudio_out.c").opt_level(2).compile("naout");
        println!("cargo:rustc-link-lib=aaudio");
        println!("cargo:rerun-if-changed=native/aaudio_out.c");
    }
    let ff = ["libavformat", "libavcodec", "libavutil", "libswresample"];
    let mut c = cc::Build::new();
    c.file("native/decoder.c").warnings(false).opt_level(2);
    for lib in ff {
        let l = pkg_config::Config::new().statik(android).probe(lib).expect(lib);
        for p in l.include_paths { c.include(p); }
    }
    c.compile("nddecoder");
    // Repeat the FFmpeg libraries after the static shim: GNU ld resolves
    // libraries left to right, so symbols referenced by libnddecoder.a would
    // otherwise miss the libraries emitted earlier by pkg-config.
    for lib in ff {
        // without the "lib" prefix: MinGW tolerates it, Linux linkers do not
        println!("cargo:rustc-link-lib={}", lib.trim_start_matches("lib"));
    }

    let tl = pkg_config::Config::new().statik(android).probe("taglib").expect("taglib");
    let mut cpp = cc::Build::new();
    cpp.cpp(true).file("native/tags.cpp").flag_if_supported("-std=c++17").warnings(false).opt_level(2);
    for p in tl.include_paths { cpp.include(p); }
    // the cross-built Windows version links TagLib statically; a native MSYS2
    // build uses MSYS2's TagLib DLL (scripts/build-windows.ps1 sets TAGLIB_SHARED)
    println!("cargo:rerun-if-env-changed=TAGLIB_SHARED");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && std::env::var_os("TAGLIB_SHARED").is_none() {
        cpp.define("TAGLIB_STATIC", None);
    }
    if android {
        cpp.cpp_link_stdlib("c++_static");
        println!("cargo:rustc-link-lib=static=c++abi");
    }
    cpp.compile("nttags");
    // Repeat the TagLib library after the static shim: GNU ld resolves
    // libraries left to right, so symbols referenced by libnttags.a would
    // otherwise miss the -ltag emitted earlier by pkg-config.
    println!("cargo:rustc-link-lib=tag");
    if android {
        println!("cargo:rustc-link-lib=z"); // compressed ID3 frames
    }
    println!("cargo:rerun-if-changed=native/decoder.c");
    println!("cargo:rerun-if-changed=native/tags.cpp");
}
