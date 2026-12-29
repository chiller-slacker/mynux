#!/bin/sh
# 在 Ubuntu 22.04（glibc 2.35）旧 glibc 环境上验收 Mynux Linux 发布目录（I17 验收）。
#
# 立场：本脚本只做验收与门禁。在比对 stderr 前过滤 ld.so 弱版本警告只是诊断手段，
# 不是根因修复；根因修复必须是在旧 glibc 环境构建、使用旧 sysroot 或 musl 静态链接，
# 使成品符号版本不超过目标环境。本脚本会如实暴露 stderr 中的警告，而不是把它抹掉。
#
# 用法：
#   ./verify_ubuntu2204.sh --release-dir ./Mynux-0.5.0-Linux [--target 2.35] [--expected-tests N]
#
# 退出码：0 全部通过；1 任一门禁失败；2 参数/环境错误。

set -eu

# Linux 验收：原生系统 PATH，剔除任何残留 Windows bin/posix（PE .exe）；
# 不继承调用者 LD_LIBRARY_PATH。
export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
unset LD_LIBRARY_PATH

RELEASE_DIR="$(pwd)"
TARGET="2.35"
EXPECTED_TESTS=""
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

while [ $# -gt 0 ]; do
    case "$1" in
        --release-dir) RELEASE_DIR="$2"; shift 2 ;;
        --target) TARGET="$2"; shift 2 ;;
        --expected-tests) EXPECTED_TESTS="$2"; shift 2 ;;
        *) echo "未知参数: $1" >&2; exit 2 ;;
    esac
done

if [ ! -d "$RELEASE_DIR" ]; then
    echo "发布目录不存在: $RELEASE_DIR" >&2
    exit 2
fi

command -v python3 >/dev/null 2>&1 || { echo "缺少 python3（审计与门禁解析需要）" >&2; exit 2; }

# 1) 当前环境 glibc 版本
echo "== 1. 环境 glibc 版本 =="
LDD_VERSION=$(ldd --version 2>/dev/null | head -n 1 || true)
echo "$LDD_VERSION"
case "$LDD_VERSION" in
    *"2.35"*) ;;
    *) echo "提示: 当前环境并非 glibc 2.35；若高于目标版本，符号上限结论不能外推到 2.35。" >&2 ;;
esac

# 2) GLIBC 符号版本上限审计（解析 ELF .gnu.version_r，不靠过滤警告）
echo "== 2. GLIBC 符号上限审计（目标 GLIBC_$TARGET） =="
python3 "$SCRIPT_DIR/audit_glibc.py" --root "$RELEASE_DIR" --target "$TARGET"

# 3) --version 启动：stderr 必须为空（旧 glibc 缺符号时 weak-version 警告会出现在这里）
echo "== 3. 启动 stderr 检查 =="
VERSION_OUT=$(cd "$RELEASE_DIR" && ./mynux --version 2>/tmp/mynux-version-err.$$ || true)
VERSION_ERR=$(cat /tmp/mynux-version-err.$$ 2>/dev/null || true)
rm -f /tmp/mynux-version-err.$$
echo "stdout: $VERSION_OUT"
if [ -n "$VERSION_ERR" ]; then
    echo "失败: ./mynux --version 的 stderr 非空（疑似 GLIBC 缺符号警告）：" >&2
    echo "$VERSION_ERR" >&2
    exit 1
fi
echo "stderr 为空"

# 4) mynux test 门禁：passed>0, failed=0, skipped=0, rc=0；可选 expected 数
echo "== 4. mynux test 门禁 =="
cd "$RELEASE_DIR"
set +e
TEST_OUT=$(./mynux test 2>&1)
TEST_RC=$?
set -e
echo "$TEST_OUT" | tail -n 5
GATE_PY="
import re, sys, json
expected = sys.argv[1] if len(sys.argv) > 1 else ''
text = sys.stdin.read()
m = re.search(r'测试汇总：通过\s*(\d+)\s*，失败\s*(\d+)\s*，跳过\s*(\d+)', text)
problems = []
rc = int(sys.argv[2]) if len(sys.argv) > 2 else 1
if not m:
    problems.append('找不到测试汇总行')
else:
    p, f, s = (int(m.group(i)) for i in (1, 2, 3))
    if p <= 0: problems.append(f'通过数 {p} 要求 > 0')
    if f != 0: problems.append(f'失败数 {f} 要求 0')
    if s != 0: problems.append(f'跳过数 {s} 要求 0')
    if expected:
        if p != int(expected): problems.append(f'通过数 {p} 与期望 {expected} 不一致')
if rc != 0: problems.append(f'退出码 {rc} 要求 0')
print(json.dumps({'problems': problems}, ensure_ascii=False))
sys.exit(1 if problems else 0)
"
if ! echo "$TEST_OUT" | python3 -c "$GATE_PY" "$EXPECTED_TESTS" "$TEST_RC"; then
    echo "测试门禁失败（详见上方输出）" >&2
    exit 1
fi

echo "== Ubuntu 22.04 / glibc $TARGET 验收通过 =="
