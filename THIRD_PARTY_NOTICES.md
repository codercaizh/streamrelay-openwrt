# Third-party code

`vendor/kcp/` contains a modified copy of the Rust KCP crate, version 0.6.0. Its upstream repository and original authors are recorded in `vendor/kcp/Cargo.toml`. The original MIT notice is preserved in `vendor/kcp/LICENSE`. Do not remove that notice when redistributing the source or binaries.

The OpenWrt packages install the following notices under `/usr/share/licenses/streamrelay/`:

- [Cargo dependencies](docs/third-party/CARGO-DEPENDENCIES.txt): original license and notice files from the locked `aarch64-unknown-linux-musl` dependency graph, including build-time/native dependencies. Regenerate with `python3 scripts/collect-licenses.py` after changing `Cargo.lock` (build the target first). The standalone package build checks that this file matches the resolved graph.
- [Rust standard library](docs/third-party/RUST-COPYRIGHT-library.html): Rust 1.100.1 standard-library notices from the official Rust toolchain distribution.
- [musl libc](docs/third-party/MUSL-COPYRIGHT) and [LLVM libunwind](docs/third-party/LLVM-LIBUNWIND-LICENSE.txt): notices matching the static Linux runtime bundled with the official Rust 1.100.1 toolchain. Rust's [runtime build configuration](https://github.com/rust-lang/rust/blob/20ddd01716a87c0fcf06ae4752d85a4abc15bcdf/src/ci/docker/scripts/musl-toolchain.sh) pins musl 1.2.5, and its [LLVM submodule](https://github.com/rust-lang/rust/tree/20ddd01716a87c0fcf06ae4752d85a4abc15bcdf/src/llvm-project) pins LLVM commit `0a5579eb649d3634a9c30ac873300cc2944fa070`.

Do not reuse the runtime notice files for a different toolchain unless its runtime contents have been reviewed.

The project’s original code is licensed under the MIT terms in the root [LICENSE](LICENSE). The vendored component and other dependencies retain their own copyright and license notices.
