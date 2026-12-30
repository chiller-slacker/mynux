#!/bin/sh
# Mynux 0.6 release acceptance gate.
#
# Runs the checks that decide whether this build may be shipped.  Every check
# prints PASS/FAIL and the script exits non-zero if any FAILed, so it can be
# used directly as a CI gate.
#
#   usage: sh acceptance.sh <path-to-mynux-binary> [<source-root>]
#
# Runs from the source root by default (so `tests/golden` is found).

set -u

BIN="${1:?usage: acceptance.sh <mynux-binary> [source-root]}"
ROOT="${2:-$(pwd)}"
TMP="${TMPDIR:-/tmp}/mynux-accept.$$"
mkdir -p "$TMP"

fails=0
checks=0

pass() { checks=$((checks + 1)); printf 'PASS  %s\n' "$1"; }
fail() { checks=$((checks + 1)); fails=$((fails + 1)); printf 'FAIL  %s\n' "$1"; }

# ---------------------------------------------------------------- 1. suite
out=$("$BIN" test 2>&1)
rc=$?
if [ $rc -eq 0 ] && printf '%s' "$out" | grep -q '失败 0'; then
  pass "mynux test rc=0 with 0 failures ($(printf '%s' "$out" | sed -n 's/.*通过 \([0-9]*\).*/\1/p' | tail -1) cases)"
else
  fail "mynux test rc=$rc"
  printf '%s\n' "$out" | tail -5
fi

# ------------------------------------------------- 2. check vs run agreement
# Every golden that runs cleanly must also pass `check`.  A false positive here
# means the editor underlines valid code.
fp=0
fplist=""
for f in "$ROOT"/tests/golden/*.mynux; do
  [ -f "$f" ] || continue
  exp=0
  [ -f "${f%.mynux}.exit" ] && exp=$(cat "${f%.mynux}.exit")
  [ "$exp" = "0" ] || continue
  "$BIN" check "$f" >/dev/null 2>&1
  if [ $? -ne 0 ]; then
    fp=$((fp + 1))
    fplist="$fplist $(basename "$f")"
  fi
done
if [ $fp -eq 0 ]; then
  pass "check agrees with run on every golden"
else
  fail "check false positives: $fp ->$fplist"
fi

# ------------------------------------------- 3. three backends must agree
xplat() {
  name="$1"; src="$2"
  printf '%s\n' "$src" > "$TMP/t.mynux"
  a=$("$BIN" run "$TMP/t.mynux" 2>&1); ra=$?
  b=$("$BIN" vm "$TMP/t.mynux" 2>&1); rb=$?
  c=$("$BIN" native "$TMP/t.mynux" 2>&1); rc2=$?
  if [ "$a" = "$b" ] && [ "$a" = "$c" ] && [ "$ra" = "$rb" ] && [ "$ra" = "$rc2" ]; then
    return 0
  fi
  printf '      %s: run(%s)=[%s] vm(%s)=[%s] native(%s)=[%s]\n' \
    "$name" "$ra" "$a" "$rb" "$b" "$rc2" "$c"
  return 1
}

agree=0
c_wrap='function main {
  let a 9223372036854775807
  echo (a + 1)
}'
c_floats='function main {
  echo (0.1 + 0.2)
  echo 1.0
}'
c_divtrunc='function main {
  echo (-7 / 2)
  echo (-7 % 3)
}'
c_unicode='function main {
  echo (text.len "中文🙂")
}'
c_recurse='function f n:Int returns:Int {
  if n <= 0 {
    return 0
  }
  return (1 + (f (n - 1)))
}
function main {
  echo (f 100)
}'
c_grouping='function main {
  echo ((2 + 3) * 4)
}'
c_loop='function main {
  let s 0
  let i 0
  while i < 1000 {
    set s s + i
    set i i + 1
  }
  echo $s
}'

for pair in wrap floats divtrunc unicode recurse grouping loop; do
  eval "body=\$c_$pair"
  if ! xplat "$pair" "$body"; then
    agree=$((agree + 1))
  fi
done

if [ $agree -eq 0 ]; then
  pass "run/vm/native agree on the core semantics set"
else
  fail "$agree core case(s) diverge across backends"
fi

# --------------------------------------------- 4. no panics on bad input
panic=0
mk() { printf '%s' "$2" > "$TMP/p.mynux"; }
trycase() {
  mk x "$2"
  "$BIN" run "$TMP/p.mynux" >/dev/null 2>&1
  r=$?
  # 101 = Rust panic, 3221225725/-1073741571 = stack overflow on Windows
  for bad in 101 134 3221225725 -1073741571 139; do
    if [ "$r" = "$bad" ]; then
      printf '      %s exited %s (crash)\n' "$1" "$r"
      panic=$((panic + 1))
      return
    fi
  done
}
trycase "empty file" ""
trycase "lone brace" "}"
trycase "unterminated fn" "function main {"
trycase "deep nest 600" "$(printf 'function main {\n'; i=0; while [ $i -lt 600 ]; do printf 'if true {\n'; i=$((i+1)); done; printf 'echo "x"\n'; i=0; while [ $i -lt 601 ]; do printf '}\n'; i=$((i+1)); done)"
trycase "big int literal" 'function main {
  let x 9223372036854775808
  echo $x
}'
if [ $panic -eq 0 ]; then
  pass "no panics or stack overflows on malformed input"
else
  fail "$panic malformed input(s) crashed"
fi

# --------------------------------------------- 5. win32 / posix specifics
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    printf 'function main {\n  echo "x" > /dev/null\n  echo "ok"\n}\n' > "$TMP/dn.mynux"
    out=$("$BIN" run "$TMP/dn.mynux" 2>&1)
    if [ "$out" = "ok" ]; then
      pass "Windows: /dev/null redirect works"
    else
      fail "Windows: /dev/null redirect -> [$out]"
    fi
    ;;
esac

# --------------------------------------------- 6. installation artefacts
if [ -n "${MYNUX_RELEASE_DIR:-}" ] && [ -d "$MYNUX_RELEASE_DIR" ]; then
  need="Mynux-0.6.0-SHA256.txt"
  if [ -f "$MYNUX_RELEASE_DIR/$need" ]; then
    pass "release hashes present"
  else
    fail "release hashes missing ($need)"
  fi
fi

printf '\n%d checks, %d failed\n' "$checks" "$fails"
rm -rf "$TMP" 2>/dev/null || true
[ $fails -eq 0 ] || exit 1
exit 0
