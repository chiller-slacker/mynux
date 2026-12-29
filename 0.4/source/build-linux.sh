#!/bin/sh
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$ROOT"
: "${CARGO:=cargo}"
: "${RUSTC:=rustc}"
"$RUSTC" --version
"$CARGO" --version
"$CARGO" fmt --all -- --check
"$CARGO" test --workspace
"$CARGO" build --release --workspace
# Atomic replacement also works while an older Mynux process is still running.
tmp_main="$ROOT/mynux.new.$$"
tmp_alias="$ROOT/mynuxc.new.$$"
cp "$ROOT/target/release/mynux" "$tmp_main"
chmod +x "$tmp_main"
mv -f "$tmp_main" "$ROOT/mynux"
cp "$ROOT/target/release/mynux" "$tmp_alias"
chmod +x "$tmp_alias"
mv -f "$tmp_alias" "$ROOT/mynuxc"
if [ -x "$ROOT/target/release/mynux-bench" ]; then
    mkdir -p "$ROOT/bin"
    cp "$ROOT/target/release/mynux-bench" "$ROOT/bin/mynux-bench"
    chmod +x "$ROOT/bin/mynux-bench"
fi
if [ -x "$ROOT/target/release/mynux-perf" ]; then
    mkdir -p "$ROOT/bin"
    cp "$ROOT/target/release/mynux-perf" "$ROOT/bin/mynux-perf"
    chmod +x "$ROOT/bin/mynux-perf"
fi
./mynux test
./mynux run examples/appendix_b.mynux >/dev/null
./mynux vm examples/vm_fib.mynux
printf '%s\n' 'Mynux Linux 构建与验收完成。'
