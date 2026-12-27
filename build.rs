fn main() {
    for file in ["vendor/kcp/ikcp.c", "vendor/kcp/ikcp.h", "src/kcp_bridge.c"] {
        println!("cargo:rerun-if-changed={file}");
    }
    cc::Build::new()
        .include("vendor/kcp")
        .files(["vendor/kcp/ikcp.c", "src/kcp_bridge.c"])
        .flag_if_supported("-Wno-unused-parameter")
        .compile("ikcp");
}
