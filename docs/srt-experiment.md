# StreamRelay SRT experiment

This branch relays the same MPEG-TS bytes using SRT/UDP and serves the same local
HTTP playlist interface. It does not remux or transcode. The production main
branch uses KCP. The experimental binary is invoked with `--srt-lab`; this selects
SRT for the catalog, health and media sessions. An internal request identifies the
selected channel; the lab app is not a generic ingest gateway.

## Quick start

1. Build the pinned SRT dependencies with `scripts/build-srt-deps.sh native /absolute/work`.
   Set `STREAMRELAY_SRT_INCLUDE=/absolute/work/prefix/include`,
   `STREAMRELAY_SRT_LIB=/absolute/work/prefix/lib`, and
   `STREAMRELAY_SRT_LINK='static=srt static=mbedcrypto dylib=c++'` on macOS
   (use `dylib=stdc++` for a Linux GCC native build).
2. Run `cargo build --locked --release --features srt-experimental`. For ARM64
   musl, use the dependency script's `aarch64-linux-musl` mode (Zig 0.14.1),
   the corresponding Rust target and matching C cross compiler. Use
   `STREAMRELAY_SRT_LINK='static=srt static=mbedcrypto static=c++ static=c++abi'`
   with the ARM64 prefix. The build script links only the official transport
   library; it does not implement its own encryption.
3. Run `scripts/stage-srt-lab.sh BINARY PO2LMO DESTDIR` to stage the OpenWrt
   overlay. It uses `streamrelay-srt` as its executable/service name and
   `streamrelay_srt` for UCI and RPC. No KCP service, config, or password is
   overwritten. Start with a private network, distinct UDP/HTTP ports
   (22100 and 55142 by default), and a fresh shared key on both ends.
4. In LuCI open **Services → StreamRelay SRT**. Set source and receiver roles as
   usual. The receiver serves `/playlist.m3u`. Disable the lab instance through
   its own service switch; no change to the original receiver is required.

Use SRT latency to choose the time available for recovery. The startup latency field directly sets SRT latency; the HTTP receiver does not add a separate startup delay.
An optional upload limit, RTT, retransmissions, loss and late drops are available where the transport supplies them. A missing transport
sample is not reported as zero. These are lab measurements, not evidence about
a TV's actual buffer or audio/video synchronization.

For local verification run `python3 tests/srt-lab.py target/release/streamrelay`.
