#!/usr/bin/env bash
# Build installable OpenWrt packages. Requires an x86_64 Linux build host.
set -euo pipefail
[[ $# -eq 2 ]] || { echo "Usage: $0 {24.10.5|25.12.2} OUTPUT_DIR" >&2; exit 64; }
version=$1
case "$version" in
  24.10.5)
    gcc=13.3.0
    fmt=ipk
    digest=0fa98c542ee07f1423ebcdce19aed464bc7f8008ef2cbe83cb723ec694ed8c56
    luci_rev=d88390be4ec9722cb427fee03368fc8c8582627d
    ;;
  25.12.2)
    gcc=14.3.0
    fmt=apk
    digest=56e60bb1bfac3eb379cbabc3fff126ac2b749b746b007268b27aba2df9d31a4f
    luci_rev=067535eaf51a59582b775a8b588a9b05810f8030
    ;;
  *) echo "Unsupported SDK version: $version" >&2; exit 64;;
esac
[[ "$(uname -sm)" == "Linux x86_64" ]] || { echo 'SDK requires x86_64 Linux' >&2; exit 64; }
[[ "$(id -u)" != 0 ]] || { echo 'Run OpenWrt SDK as a non-root user' >&2; exit 64; }
src=$(cd "$(dirname "$0")/.." && pwd)
# The shipped runtime notices match this Rust distribution, not arbitrary
# versions of the self-contained musl runtime.
if [[ "$(cd "$src" && rustc --version --verbose | sed -n 's/^commit-hash: //p')" != 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf ]]; then
  echo 'Use official Rust 1.100.1 or update the bundled runtime notices' >&2
  exit 1
fi
mkdir -p "$2"
out=$(cd "$2" && pwd)
tmp=$(mktemp -d "${RUNNER_TEMP:-/tmp}/streamrelay-sdk.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
tarname="openwrt-sdk-$version-mediatek-filogic_gcc-${gcc}_musl.Linux-x86_64.tar.zst"
base="https://downloads.openwrt.org/releases/$version/targets/mediatek/filogic"
cd "$tmp"
curl --fail --location --retry 3 --output sdk.tar.zst "$base/$tarname"
printf '%s  %s\n' "$digest" sdk.tar.zst | sha256sum --check
mkdir sdk
tar --zstd -xf sdk.tar.zst -C sdk --strip-components=1
rm sdk.tar.zst
sdk="$tmp/sdk"
# feeds.buildinfo pins the feed revisions used for the SDK release.
curl --fail --location --retry 3 --output "$sdk/feeds.conf" "$base/feeds.buildinfo"
grep -Eq "^src-git luci https://[^ ]+\\^$luci_rev$" "$sdk/feeds.conf"

# Build C dependencies with the SDK compiler. Rust LLD links the Rust target
# against its bundled musl runtime, so no target libgcc or loader is needed.
tc=( "$sdk"/staging_dir/toolchain-*/bin/aarch64-openwrt-linux-musl-gcc )
[[ ${#tc[@]} -eq 1 && -x ${tc[0]} ]]
export STAGING_DIR="$sdk/staging_dir/target-aarch64_cortex-a53_musl"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CC_aarch64_unknown_linux_musl="${tc[0]}"
export AR_aarch64_unknown_linux_musl="${tc[0]%-gcc}-ar"
export CARGO_TARGET_DIR="$tmp/rust-target"
(cd "$src" && cargo build --locked --release --target aarch64-unknown-linux-musl)
python3 "$src/scripts/collect-licenses.py" --check
core="$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/streamrelay"
grep -q 'AArch64' <<<"$(readelf -h "$core")"
headers=$(readelf -l "$core")
if grep -q 'INTERP' <<<"$headers"; then
  echo 'Core unexpectedly requires an ELF interpreter' >&2; exit 1
fi

cd "$sdk"
./scripts/feeds update packages luci
./scripts/feeds install -p luci luci-base
[[ "$(git -C feeds/luci rev-parse HEAD)" == "$luci_rev" ]]
make -C feeds/luci/modules/luci-base/src po2lmo CC=cc
mkdir -p package/streamrelay/files
cp "$src/openwrt/Makefile" package/streamrelay/
cp "$src/LICENSE" "$src/THIRD_PARTY_NOTICES.md" package/streamrelay/files/
cp "$src/vendor/kcp/LICENSE" package/streamrelay/files/KCP-LICENSE
cp "$src"/docs/third-party/* package/streamrelay/files/
install -m 0755 "$core" package/streamrelay/files/streamrelay
for asset in streamrelay-launch streamrelay.init streamrelay.config streamrelay.keep streamrelay.js streamrelay-menu.json streamrelay-rpc luci-app-streamrelay.json; do
  cp "$src/dist/$asset" package/streamrelay/files/
done
feeds/luci/modules/luci-base/src/po2lmo "$src/dist/po/zh_Hans/streamrelay.po" package/streamrelay/files/streamrelay.zh-cn.lmo
test -s package/streamrelay/files/streamrelay.zh-cn.lmo
cat >>.config <<'CONFIG'
CONFIG_PACKAGE_streamrelay=m
CONFIG_PACKAGE_luci-app-streamrelay=m
CONFIG
make defconfig
grep -Eq '^CONFIG_PACKAGE_streamrelay=[my]' .config
grep -Eq '^CONFIG_PACKAGE_luci-app-streamrelay=[my]' .config
# Both payloads are already built here: a static Rust ELF and LuCI assets.
# The official SDK omits core target headers that a rebuild of luci-base's
# dependency tree would need. Package only this project; keep DEPENDS in
# the recipes, so opkg/apk still resolves dependencies from firmware feeds.
make -j2 package/streamrelay/compile NO_DEPS=1 V=s

# Do not report success unless this run produced both distinct installable files.
for stem in streamrelay luci-app-streamrelay; do
  mapfile -t matches < <(find bin -type f \( -name "${stem}_*.${fmt}" -o -name "${stem}-[0-9]*.${fmt}" \))
  [[ ${#matches[@]} -eq 1 ]] || { printf 'Expected one %s package, found %s\n' "$stem" "${#matches[@]}" >&2; exit 1;}
  cp "${matches[0]}" "$out/"
done
(
  cd "$out"
  sha256sum -- *."$fmt" > SHA256SUMS
)
