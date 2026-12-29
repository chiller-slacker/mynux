#!/usr/bin/env bash
# Kali 侧最终基准原始采集：native / vm / treewalk 稳态各 90 轮，Python 对照。
# 仅采集原始 JSON（含 checksum/expected_total/ok），统计量在 Windows 侧复算。
set -u
ROOT=/home/kali/Mynux-Linux
PERF="$ROOT/.work/integration-target/release/mynux-perf"
ALGO="$ROOT/benchmarks/performance/algo"
OUT="$ROOT/benchmarks/performance/results/final-kali.raw.json"
LIMIT=10000
WARM=5
SAMP=90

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
