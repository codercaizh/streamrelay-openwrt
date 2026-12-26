fn main() {
    println!("cargo:rerun-if-changed=src/srt_shim.c");
    if std::env::var_os("CARGO_FEATURE_SRT_EXPERIMENTAL").is_none() {
        return;
    }
    for key in [
        "STREAMRELAY_SRT_INCLUDE",
        "STREAMRELAY_SRT_LIB",
        "STREAMRELAY_SRT_LINK",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let mut cc = cc::Build::new();
    cc.file("src/srt_shim.c");
    if let Some(path) = std::env::var_os("STREAMRELAY_SRT_INCLUDE") {
        cc.include(path);
    }
    cc.compile("streamrelay_srt_shim");
    if let Ok(paths) = std::env::var("STREAMRELAY_SRT_LIB") {
        for path in std::env::split_paths(&paths) {
            println!("cargo:rustc-link-search=native={}", path.display());
        }
    }
    for lib in std::env::var("STREAMRELAY_SRT_LINK")
        .unwrap_or_else(|_| "dylib=srt".into())
        .split_whitespace()
    {
        println!("cargo:rustc-link-lib={lib}");
    }
}
