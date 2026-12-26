#!/usr/bin/env bash
# Build only upstream SRT and its unmodified cryptographic dependency.
# Usage: build-srt-deps.sh <native|aarch64-linux-musl> <absolute-work-directory>
# Build products are installed to WORK/prefix; intermediates stay in WORK.
set -euo pipefail
[[ $# = 2 ]] || { echo "usage: $0 <native|aarch64-linux-musl> <absolute-work-directory>" >&2; exit 2; }
target=$1
[[ "$2" = /* ]] || { echo "work directory must be absolute" >&2; exit 2; }
mkdir -p "$2"
d=$(cd "$2" && pwd)
jobs=${BUILD_JOBS:-5}
srt_rev=a8c6b65520f814c5bd8f801be48c33ceece7c4a6
mbed_rev=82e69999f91126589a28b70dd75b69fbcabe2711
get_source() {
  local url=$1 tag=$2 commit=$3 dest=$4
  if [[ ! -e "$dest" ]]; then
    git clone -q --depth=1 --branch "$tag" "$url" "$dest"
  fi
  [[ "$(git -C "$dest" rev-parse HEAD)" = "$commit" ]]
  git -C "$dest" diff --quiet HEAD --
}
get_source https://github.com/Haivision/srt.git v1.5.4 "$srt_rev" "$d/srt"
get_source https://github.com/Mbed-TLS/mbedtls.git v3.6.8 "$mbed_rev" "$d/mbedtls"
git -C "$d/mbedtls" submodule update --init --recursive --depth 1
[[ -z "$(git -C "$d/mbedtls" submodule status --recursive | grep -E '^[-+U]' || :)" ]]
case "$target" in
  native) extra=(); cc=${CC:-cc}; cxx=${CXX:-c++};;
  aarch64-linux-musl)
    zig=${ZIG:-zig}
    command -v "$zig" >/dev/null
    zig=$(command -v "$zig")
    [[ "$("$zig" version)" = 0.14.1 ]]
    if [[ "$d" == *' '* || "$zig" == *' '* ]]; then echo "Avoid spaces in Zig and build directory paths" >&2; exit 2; fi
    for spec in 'cc cc' 'cxx c++' 'ar ar' 'ranlib ranlib'; do
      out=${spec% *}; mode=${spec#* }; tflag=''
      if [[ "$out" == cc || "$out" == cxx ]]; then tflag="-target $target"; fi
      printf '#!/bin/sh\nexec "%s" %s %s "$@"\n' "$zig" "$mode" "$tflag" >"$d/zig-$out"
      chmod +x "$d/zig-$out"
    done
    cc="$d/zig-cc"; cxx="$d/zig-cxx"
    cat >"$d/toolchain.cmake" <<EOF
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR aarch64)
set(CMAKE_C_COMPILER $cc)
set(CMAKE_CXX_COMPILER $cxx)
set(CMAKE_AR $d/zig-ar)
set(CMAKE_RANLIB $d/zig-ranlib)
set(CMAKE_EXE_LINKER_FLAGS_INIT "-static")
set(CMAKE_FIND_ROOT_PATH $d/prefix)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
EOF
    extra=(-DCMAKE_TOOLCHAIN_FILE="$d/toolchain.cmake")
    ;;
  *) echo "unsupported target: $target" >&2; exit 2 ;;
esac
stamp="$d/.target"
[[ ! -f "$stamp" || "$(cat "$stamp")" = "$target" ]] || { echo "Use a separate directory per target" >&2; exit 2; }
printf '%s\n' "$target" >"$stamp"
prefix="$d/prefix"
common=(-DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_INSTALL_LIBDIR=lib)
cmake -S "$d/mbedtls" -B "$d/b-mbed" "${extra[@]}" "${common[@]}" -DENABLE_TESTING=OFF -DENABLE_PROGRAMS=OFF -DUSE_SHARED_MBEDTLS_LIBRARY=OFF -DUSE_STATIC_MBEDTLS_LIBRARY=ON
cmake --build "$d/b-mbed" --parallel "$jobs"
cmake --install "$d/b-mbed"
cmake -S "$d/srt" -B "$d/b-srt" "${extra[@]}" "${common[@]}" -DCMAKE_PREFIX_PATH="$prefix" -DENABLE_ENCRYPTION=ON -DUSE_ENCLIB=mbedtls -DSTATIC_MBEDTLS=ON -DENABLE_STATIC=ON -DENABLE_SHARED=OFF -DENABLE_APPS=OFF -DENABLE_TESTING=OFF -DENABLE_UNITTESTS=OFF -DENABLE_CXX11=ON -DCMAKE_POLICY_VERSION_MINIMUM=3.5
cmake --build "$d/b-srt" --parallel "$jobs"
cmake --install "$d/b-srt"
case "$target" in
  aarch64-linux-musl)
    cat >"$d/cxx-probe.cpp" <<'EOF'
#include <string>
int main(int argc, char** argv) { return std::string(argv[argc-1]).empty(); }
EOF
    "$cxx" -O2 -static -v "$d/cxx-probe.cpp" -o "$d/cxx-probe" >"$d/cxx-probe.log" 2>&1
    for lib in 'libc++.a' 'libc++abi.a'; do
      # Zig reports the exact selected ELF archives on its final ld.lld line.
      # Do not rely on guessing which target an opaque Zig cache directory is.
      f=$(awk -v l="$lib" '$1 == "ld.lld" {for (i=1;i<=NF;i++) if (substr($i,length($i)-length(l),length(l)+1)=="/" l) print $i}' "$d/cxx-probe.log" | tail -1)
      [[ -f "$f" ]]
      cp "$f" "$prefix/lib/$lib"
    done
    ;;
esac
symbols=${SRT_REQUIRED_SYMBOLS:-"srt_startup srt_cleanup srt_create_socket srt_bind srt_listen srt_accept srt_connect srt_send srt_recv srt_getsockflag srt_setsockflag srt_bstats srt_close"}
{
  printf '#include <srt/srt.h>\nint main() {\n'
  index=0
  for sym in $symbols; do
    [[ "$sym" =~ ^srt_[A-Za-z0-9_]+$ ]] || { echo "invalid symbol: $sym" >&2; exit 1; }
    printf '  __typeof__(&%s) volatile p%s = &%s; if (!p%s) return 1;\n' "$sym" "$index" "$sym" "$index"
    index=$((index+1))
  done
  printf '  return 0;\n}\n'
} >"$d/srt-symbols.c"
"$cc" -O2 -I"$prefix/include" -c "$d/srt-symbols.c" -o "$d/srt-symbols.o"
if [[ "$target" = native ]]; then
  "$cxx" "$d/srt-symbols.o" "$prefix/lib/libsrt.a" "$prefix/lib/libmbedcrypto.a" -pthread -o "$d/srt-symbols"
  "$d/srt-symbols"
else
  "$cxx" -static "$d/srt-symbols.o" "$prefix/lib/libsrt.a" "$prefix/lib/libmbedcrypto.a" -pthread -o "$d/srt-symbols"
fi
mkdir -p "$prefix/share/licenses"
cp "$d/srt/LICENSE" "$prefix/share/licenses/SRT-LICENSE"
cp "$d/mbedtls/LICENSE" "$prefix/share/licenses/MBEDTLS-LICENSE"
if [[ "$target" = aarch64-linux-musl ]]; then
  zigdir=$(dirname "$zig")
  if [[ -f "$zigdir/lib/libcxx/LICENSE.TXT" ]]; then cp "$zigdir/lib/libcxx/LICENSE.TXT" "$prefix/share/licenses/LIBCXX-LICENSE"; fi
  if [[ -f "$zigdir/lib/libcxxabi/LICENSE.TXT" ]]; then cp "$zigdir/lib/libcxxabi/LICENSE.TXT" "$prefix/share/licenses/LIBCXXABI-LICENSE"; fi
fi
printf 'SRT v1.5.4 (%s) and Mbed TLS v3.6.8 (%s), %s\n' "$srt_rev" "$mbed_rev" "$target"
printf '%s\n' "$prefix"
