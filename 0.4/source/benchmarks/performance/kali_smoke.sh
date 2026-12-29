#!/usr/bin/env bash
# Release smoke：Kali 侧 native/vm/treewalk/python 各少量样本（warmup 2, repeats 5）。
# 仅验证发布候选结果与数量级，不替代 FINAL 90 样本统计。
set -u
ROOT=/home/kali/Mynux-Linux
PERF="$ROOT/.work/integration-target/release/mynux-perf"
ALGO="$ROOT/benchmarks/performance/algo"
OUT="$ROOT/benchmarks/performance/results/release-smoke-kali.raw.json"
LIMIT=10000
WARM=2
SAMP=5

mkdir -p "$(dirname "$OUT")"

run_perf () {
  local backend="$1"
  "$PERF" --backend "$backend" --warmup "$WARM" --repeats "$SAMP" --limit "$LIMIT" --batch 1
}

{
  echo "{"
  echo "  \"host\": \"$(uname -a)\","
  echo "  \"python\": \"$(python3 --version 2>&1)\","
  echo "  \"input_limit\": $LIMIT,"
  echo "  \"steady\": ["
  echo "    $(run_perf native),"
  echo "    $(run_perf vm),"
  echo "    $(run_perf treewalk),"
  echo "    $(python3 "$ALGO/prime.py" "$WARM" "$SAMP" "$LIMIT" 1)"
  echo "  ]"
  echo "}"
} > "$OUT"

echo "wrote $OUT"
