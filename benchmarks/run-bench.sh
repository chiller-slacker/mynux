#!/usr/bin/env sh
# Mynux 性能基准启动脚本（Linux / macOS / Git Bash）
# 用法：./benchmarks/run-bench.sh [--samples 15] [--warmup 3] [--out-dir DIR] [--exe PATH] [--no-cleanup]
set -e

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(dirname "$here")
cd "$root"

if [ -x "$root/bin/mynux-bench" ]; then
    exec "$root/bin/mynux-bench" "$@"
fi
exec cargo run -p mynux-bench -- "$@"
