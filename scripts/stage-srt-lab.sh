#!/bin/sh
# Stage a self-contained, isolated rootfs overlay for the experimental service.
set -eu
[ "$#" = 3 ] || { echo "usage: $0 SRT_BINARY PO2LMO DESTDIR" >&2; exit 2; }
src=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
bin=$1
po2lmo=$2
out=$3
[ -x "$bin" ] && [ -x "$po2lmo" ] && [ ! -e "$out" ] || exit 2
install -d "$out/usr/bin" "$out/usr/libexec/rpcd" "$out/etc/init.d" "$out/etc/config" \
    "$out/www/luci-static/resources/view" "$out/usr/share/luci/menu.d" "$out/usr/share/rpcd/acl.d" \
    "$out/usr/lib/lua/luci/i18n" "$out/usr/share/licenses/streamrelay-srt"
install -m 755 "$bin" "$out/usr/bin/streamrelay-srt"
install -m 755 "$src/dist/streamrelay-launch" "$out/usr/libexec/streamrelay-srt-launch"
install -m 755 "$src/dist/streamrelay.init" "$out/etc/init.d/streamrelay-srt"
install -m 644 "$src/dist/streamrelay.config" "$out/etc/config/streamrelay_srt"
install -m 755 "$src/dist/streamrelay-rpc" "$out/usr/libexec/rpcd/streamrelay_srt"
install -m 644 "$src/dist/streamrelay.js" "$out/www/luci-static/resources/view/streamrelay-srt.js"
install -m 644 "$src/dist/streamrelay-menu.json" "$out/usr/share/luci/menu.d/luci-app-streamrelay-srt.json"
install -m 644 "$src/dist/luci-app-streamrelay.json" "$out/usr/share/rpcd/acl.d/luci-app-streamrelay-srt.json"
"$po2lmo" "$src/dist/po/zh_Hans/streamrelay.po" "$out/usr/lib/lua/luci/i18n/streamrelay-srt.zh-cn.lmo"
test -s "$out/usr/lib/lua/luci/i18n/streamrelay-srt.zh-cn.lmo"
for license in "$src"/LICENSE "$src"/THIRD_PARTY_NOTICES.md "$src"/docs/srt-native/* "$src"/docs/third-party/*; do
    install -m 644 "$license" "$out/usr/share/licenses/streamrelay-srt/"
done
install -m 644 "$src/vendor/kcp/LICENSE" "$out/usr/share/licenses/streamrelay-srt/KCP-LICENSE"
