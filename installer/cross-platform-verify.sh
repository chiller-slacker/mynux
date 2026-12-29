#!/bin/sh
# Mynux 0.5 跨平台验证脚本（G 领域：安装 / 发布 / 跨平台）。
#
# 双平台分支：
#   Linux（Kali / Ubuntu 等）：PATH 重置为原生系统路径，并主动剔除任何
#     Windows 随附 bin/posix（busybox PE .exe）条目；重任务经 flock 串行、
#     --offline -j 2；OPENSSL_DIR 仅编译期定位，不设 LD_LIBRARY_PATH。
#   Windows（Git Bash / busybox sh）：PATH 前置 <root>\bin\posix；
#     跑 mynux --version 与 mynux test 门禁。
#
# 用法：
#   ./installer/cross-platform-verify.sh [选项]
#
# 选项：
#   --src-dir DIR       源码副本目录（默认脚本上两级）。
#   --target-dir DIR    独立 cargo target 目录（默认 /tmp 临时目录）。
#   --min-tests N       mynux test 通过数下限，默认 101（固定回归地板，不可调低）。
#   --offline           所有 cargo 命令加 --offline（离线缓存齐全时使用）。
#   --skip-build        跳过 cargo test / build（复用已有 target 产物）。
#   --skip-smoke        跳过安装/卸载冒烟（仅 Linux 分支）。
#   --glibc-target X.Y  glibc 符号上限目标，默认 2.35。
#   --mynux-bin PATH    （Windows 分支）显式指定 mynux.exe 路径。
#
# 退出码：0 全部通过；1 任一门禁失败；2 参数 / 环境错误。

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
SRC_DIR="$SCRIPT_DIR/../.."
TARGET_DIR=""
MIN_TESTS=101
OFFLINE=0
SKIP_BUILD=0
SKIP_SMOKE=0
GLIBC_TARGET=2.35
MYNUX_BIN=""

while [ $# -gt 0 ]; do
    case "$1" in
        --src-dir) SRC_DIR="$2"; shift 2 ;;
        --target-dir) TARGET_DIR="$2"; shift 2 ;;
        --min-tests) MIN_TESTS="$2"; shift 2 ;;
        --offline) OFFLINE=1; shift ;;
        --skip-build) SKIP_BUILD=1; shift ;;
        --skip-smoke) SKIP_SMOKE=1; shift ;;
        --glibc-target) GLIBC_TARGET="$2"; shift 2 ;;
        --mynux-bin) MYNUX_BIN="$2"; shift 2 ;;
        -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
        *) echo "未知参数: $1" >&2; exit 2 ;;
    esac
done

# --- OS 判定 ------------------------------------------------------------------
UNAME_S=$(uname -s 2>/dev/null || echo unknown)
case "$UNAME_S" in
    Linux*) OS=linux ;;
    MINGW*|MSYS*|CYGWIN*) OS=windows ;;
    Darwin*) OS=macos ;;
    *) OS=unknown ;;
esac

# 从 ':' 分隔的 PATH 中剔除 Windows 随附 POSIX 命令目录（bin/posix 内为 PE .exe）。
# 防呆关键：即使调用者 PATH 里已有 bin/posix，Linux 分支也不得继承它。
strip_posix_entries() {
    _old=$1
    _new=""
    _ifs=$IFS
    IFS=':'
    for _d in $_old; do
        case "$_d" in
            */bin/posix|*[/\\]bin[/\\]posix) continue ;;
            *)
                if [ -z "$_new" ]; then
                    _new=$_d
                else
                    _new="$_new:$_d"
                fi
                ;;
        esac
    done
    IFS=$_ifs
    printf '%s' "$_new"
}

[ -d "$SRC_DIR" ] || { echo "错误: 源码目录不存在: $SRC_DIR" >&2; exit 2; }
case "$MIN_TESTS" in (*[!0-9]*) echo "错误: --min-tests 必须是正整数" >&2; exit 2 ;; esac
[ "$MIN_TESTS" -ge 101 ] || { echo "错误: --min-tests 不得低于回归地板 101" >&2; exit 2; }

# 跨平台测试门禁解析脚本（避免在两个分支重复内联 Python）。
GATE_PY=$(mktemp "${TMPDIR:-/tmp}/mynux-gate-XXXXXX")
trap 'rm -f "$GATE_PY"' EXIT
cat >"$GATE_PY" <<'PY'
import json
import re
import sys

min_tests, rc, out_file = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
with open(out_file, encoding='utf-8', errors='replace') as fh:
    text = fh.read()
m = re.search(r'测试汇总：通过\s*(\d+)\s*，失败\s*(\d+)\s*，跳过\s*(\d+)', text)
problems = []
if not m:
    problems.append('找不到 `测试汇总：通过 N，失败 F，跳过 S` 汇总行')
else:
    p, f, s = (int(m.group(i)) for i in (1, 2, 3))
    if p < min_tests:
        problems.append(f'通过数 {p} 低于下限 {min_tests}')
    if f != 0:
        problems.append(f'失败数 {f} 要求 0')
    if s != 0:
        problems.append(f'跳过数 {s} 要求 0')
if rc != 0:
    problems.append(f'退出码 {rc} 要求 0')
print(json.dumps({'problems': problems}, ensure_ascii=False))
sys.exit(1 if problems else 0)
PY

# 定位可用的 Python 解释器（Windows 可能只有 python，没有 python3）。
PYBIN=python3
command -v python3 >/dev/null 2>&1 || PYBIN=python

gate_test_output() {
    # $1 = 退出码；$2 = 输出文件；门禁失败即退出 1。
    _rc=$1
    _out=$2
    tail -n 8 "$_out"
    "$PYBIN" "$GATE_PY" "$MIN_TESTS" "$_rc" "$_out"
}

# --- Windows 分支 -------------------------------------------------------------
if [ "$OS" = "windows" ]; then
    POSIX_DIR="$SRC_DIR/bin/posix"
    [ -d "$POSIX_DIR" ] || { echo "错误: 缺少 Windows POSIX 命令目录: $POSIX_DIR" >&2; exit 2; }
    # Windows 才前置 bin\posix（busybox-w32 的 sh/mkdir/sleep/echo/false 等）。
    export PATH="$POSIX_DIR;$SRC_DIR;$PATH"

    REL="$SRC_DIR/target/release"
    [ -z "$MYNUX_BIN" ] && MYNUX_BIN="$REL/mynux.exe"
    [ -f "$MYNUX_BIN" ] || { echo "错误: Windows release 产物缺失: $MYNUX_BIN（先跑 build-windows.ps1）" >&2; exit 1; }

    echo "== Windows 环境 =="
    uname -a
    echo "SRC_DIR=$SRC_DIR"
    echo "MYNUX_BIN=$MYNUX_BIN"
    echo "sh=$(command -v sh 2>/dev/null || true)"

    "$MYNUX_BIN" --version

    TEST_OUT=$(mktemp "${TMPDIR:-/tmp}/mynux-win-test-XXXXXX")
    set +e
    "$MYNUX_BIN" test "$SRC_DIR/tests" >"$TEST_OUT" 2>&1
    TEST_RC=$?
    set -e
    gate_test_output "$TEST_RC" "$TEST_OUT"
    rm -f "$TEST_OUT"

    echo "== Windows 跨平台验证通过 =="
    exit 0
fi

# --- Linux / macOS 分支（本卡验收重点：Kali 原生 PATH） -----------------------
# 1) 重置为原生系统 PATH；即便调用者 PATH 已带 bin/posix，也主动剔除。
NATIVE_PATH=$(strip_posix_entries "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
export PATH="$NATIVE_PATH"
# 2) 工具链定位：~/.cargo/env 只在非登录 shell 缺失 PATH 时补 source。
. "$HOME/.cargo/env" 2>/dev/null || true
export PATH="$HOME/.cargo/bin:$PATH"
unset LD_LIBRARY_PATH

# OpenSSL 编译头绕过：部分 Kali 镜像缺 libssl-dev / pkg-config。若 conda 前缀
# 自带 openssl 头文件，仅导出 OPENSSL_DIR 供编译期定位；不设 LD_LIBRARY_PATH，
# 链接器仍按默认路径解析系统 libssl.so.3 / libcrypto.so.3（审计脚本复核）。
if [ -z "${OPENSSL_DIR:-}" ] && [ -f /opt/miniconda3/include/openssl/ssl.h ]; then
    export OPENSSL_DIR=/opt/miniconda3
fi

command -v cargo >/dev/null 2>&1 || { echo "错误: 缺少 cargo（请安装 Rust 或 source ~/.cargo/env）" >&2; exit 2; }
command -v rustc >/dev/null 2>&1 || { echo "错误: 缺少 rustc" >&2; exit 2; }
command -v "$PYBIN" >/dev/null 2>&1 || { echo "错误: 缺少 python3（审计与门禁解析需要）" >&2; exit 2; }

# 防呆：sh 不得解析到 Windows PE .exe（G3 昨晚错误示范：Linux 前置 bin/posix）。
sh_probe=$(command -v sh 2>/dev/null || true)
case "$sh_probe" in
    *.exe) echo "错误: Linux 分支 sh 解析到 Windows PE: $sh_probe（不得在 Linux 前置 bin/posix）" >&2; exit 1 ;;
esac

if [ -z "$TARGET_DIR" ]; then
    TARGET_DIR=$(mktemp -d "${TMPDIR:-/tmp}/mynux-cross-target-XXXXXX")
fi
export CARGO_TARGET_DIR="$TARGET_DIR"

echo "== Linux 环境 =="
uname -a
ldd --version 2>/dev/null | head -n 1 || true
cargo --version
rustc --version
echo "SRC_DIR=$SRC_DIR"
echo "TARGET_DIR=$TARGET_DIR"
echo "PATH=$PATH"
echo "sh=$sh_probe"

OFFLINE_FLAG=""
[ "$OFFLINE" -eq 1 ] && OFFLINE_FLAG="--offline"

# 3) Rust 工作区测试与 release 构建（独立 target；Kali 重任务 flock 串行防 OOM）。
if [ "$SKIP_BUILD" -eq 0 ]; then
    echo "== 1. cargo test --workspace $OFFLINE_FLAG -j 2 =="
    flock -w 3600 /tmp/mynux-kali-heavy-build.lock cargo test --workspace $OFFLINE_FLAG -j 2
    echo "== 2. cargo build --release --workspace $OFFLINE_FLAG -j 2 =="
    flock -w 3600 /tmp/mynux-kali-heavy-build.lock cargo build --release --workspace $OFFLINE_FLAG -j 2
fi

REL="$TARGET_DIR/release"
[ -f "$REL/mynux" ] || { echo "错误: release 产物缺失: $REL/mynux" >&2; exit 1; }

# 4) glibc 符号上限审计（纯 Python ELF 解析，不过滤 stderr 警告）。
echo "== 3. glibc 符号上限审计（目标 GLIBC_$GLIBC_TARGET） =="
python3 "$SRC_DIR/installer/audit/audit_glibc.py" --root "$REL" --target "$GLIBC_TARGET"

# 5) mynux test 门禁：passed >= MIN_TESTS、failed=0、skipped=0、rc=0；原生 PATH。
echo "== 4. mynux test 门禁（下限 $MIN_TESTS，原生 PATH） =="
TEST_OUT_FILE=$(mktemp "${TMPDIR:-/tmp}/mynux-test-out-XXXXXX")
set +e
( cd "$REL" && ./mynux test "$SRC_DIR/tests" ) >"$TEST_OUT_FILE" 2>&1
TEST_RC=$?
set -e
gate_test_output "$TEST_RC" "$TEST_OUT_FILE"
rm -f "$TEST_OUT_FILE"

if [ "$SKIP_SMOKE" -eq 1 ]; then
    echo "== 5. 安装/卸载冒烟已跳过 =="
    echo "跨平台验证通过（冒烟跳过）。"
    exit 0
fi

# 6) 安装 / 卸载冒烟：隔离临时前缀，不写 ~/.local、不写系统目录。
echo "== 5. 安装/卸载冒烟（隔离前缀） =="
STAGE=$(mktemp -d "${TMPDIR:-/tmp}/mynux-cross-stage-XXXXXX")
SMOKE_PREFIX=$(mktemp -d "${TMPDIR:-/tmp}/mynux-smoke-prefix-XXXXXX")
TARBALL=""
cleanup() {
    rm -rf "$STAGE" "$SMOKE_PREFIX" "${TARBALL:-}"
}
trap cleanup EXIT

cp "$REL/mynux" "$STAGE/mynux"
chmod +x "$STAGE/mynux"
# mynuxc 是主入口别名（cargo 只产出 mynux），与发布 staging 口径一致。
cp "$REL/mynux" "$STAGE/mynuxc"
chmod +x "$STAGE/mynuxc"
for d in app examples tests docs benchmarks installer; do
    [ -d "$SRC_DIR/$d" ] && cp -R "$SRC_DIR/$d" "$STAGE/$d"
done
# 次要命令入口；cargo 产物在 $REL 根，旧版镜像布局在 $REL/bin，两处都找。
for stem in mynux-bench mynux-perf mynux-rt-wave3 mynux-vm-wave3 \
            mynux-native-run mynux-aot mynux-lsp mynux-dbg mynux-prof; do
    if [ -f "$REL/$stem" ]; then
        extra_src="$REL/$stem"
    elif [ -f "$REL/bin/$stem" ]; then
        extra_src="$REL/bin/$stem"
    else
        continue
    fi
    mkdir -p "$STAGE/bin"
    cp "$extra_src" "$STAGE/bin/$stem"
    chmod +x "$STAGE/bin/$stem"
done

TARBALL=$(mktemp "${TMPDIR:-/tmp}/mynux-smoke-XXXXXX.tar.gz")
tar -czf "$TARBALL" -C "$STAGE" .

"$SRC_DIR/installer/linux/install.sh" --release "$TARBALL" \
    --prefix "$SMOKE_PREFIX" --no-desktop
"$SMOKE_PREFIX/bin/mynux" --version
"$SRC_DIR/installer/linux/uninstall.sh" --prefix "$SMOKE_PREFIX" --yes
[ -f "$SMOKE_PREFIX/bin/mynux" ] && { echo "错误: 卸载后二进制残留" >&2; exit 1; }

echo "== 跨平台验证通过 =="
