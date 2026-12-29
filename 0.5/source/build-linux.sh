#!/bin/sh
# Mynux Linux 本地构建与验收（开发树；正式发布打包走 package-release.py）。
#
# 纪律：Linux 上绝不前置仓库 bin/posix（内为 Windows busybox PE .exe）；
# PATH 只保留原生系统路径 + ~/.cargo/bin；OPENSSL_DIR 仅编译期定位，
# 不设 LD_LIBRARY_PATH。
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$ROOT"

: "${CARGO:=cargo}"
: "${RUSTC:=rustc}"
# 离线构建：依赖已在本地缓存时默认 --offline；MYNUX_NO_OFFLINE=1 可关闭。
OFFLINE_FLAG="--offline"
[ "${MYNUX_NO_OFFLINE:-0}" = "1" ] && OFFLINE_FLAG=""

# 原生系统 PATH（剔除任何残留 bin/posix）；cargo bin 仅用于工具链调用。
export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$HOME/.cargo/bin"
unset LD_LIBRARY_PATH
if [ -z "${OPENSSL_DIR:-}" ] && [ -f /opt/miniconda3/include/openssl/ssl.h ]; then
    export OPENSSL_DIR=/opt/miniconda3
fi

"$RUSTC" --version
"$CARGO" --version
"$CARGO" fmt --all -- --check
"$CARGO" test --workspace $OFFLINE_FLAG -j 2
"$CARGO" build --release --workspace $OFFLINE_FLAG -j 2

# Atomic replacement also works while an older Mynux process is still running.
tmp_main="$ROOT/mynux.new.$$"
tmp_alias="$ROOT/mynuxc.new.$$"
cp "$ROOT/target/release/mynux" "$tmp_main"
chmod +x "$tmp_main"
mv -f "$tmp_main" "$ROOT/mynux"
cp "$ROOT/target/release/mynux" "$tmp_alias"
chmod +x "$tmp_alias"
mv -f "$tmp_alias" "$ROOT/mynuxc"
for stem in mynux-bench mynux-perf mynux-rt-wave3 mynux-vm-wave3 \
            mynux-native-run mynux-aot mynux-lsp mynux-dbg mynux-prof; do
    if [ -x "$ROOT/target/release/$stem" ]; then
        mkdir -p "$ROOT/bin"
        cp "$ROOT/target/release/$stem" "$ROOT/bin/$stem"
        chmod +x "$ROOT/bin/$stem"
    fi
done
./mynux test "$ROOT/tests"
./mynux run examples/appendix_b.mynux >/dev/null
./mynux vm examples/vm_fib.mynux
printf '%s\n' 'Mynux Linux 构建与验收完成。'
