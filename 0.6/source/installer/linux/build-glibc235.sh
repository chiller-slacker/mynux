#!/bin/bash
# 在任意 glibc 版本较高的 Debian/Ubuntu/Kali x86_64 机器上，针对 Ubuntu 22.04 (jammy)
# glibc 2.35 sysroot 交叉链接 Mynux Linux release，避免在目标系统启动时产生
# ld.so weak version `GLIBC_2.39` not found 等 stderr 警告（诊断问题 I17）。
#
# 仅使用当前用户目录作为下载与解包根目录（默认 $HOME/.cache/mynux-glibc235），
# 不写系统目录、不安装任何软件包；需要系统已有 gcc/ld/curl/python3/dpkg-deb。
# 用法：bash installer/linux/build-glibc235.sh [目标target目录]

set -eu

CACHE_DIR="${MYNUX_GLIBC235_CACHE:-$HOME/.cache/mynux-glibc235}"
DEBS="$CACHE_DIR/debs"
SYS="$CACHE_DIR/sysroot"
CALLER_PWD="$PWD"
# Resolve the repository root before cd'ing into the cache: callers invoke this
# script by relative path (installer/linux/build-glibc235.sh).
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
OUT_TARGET="${1:-$ROOT/target-glibc235}"
case "$OUT_TARGET" in
  /*) ;;
  *) OUT_TARGET="$CALLER_PWD/$OUT_TARGET" ;;
esac

mkdir -p "$DEBS" "$SYS"
cd "$DEBS"

MIRROR="${UBUNTU_MIRROR:-https://mirrors.tuna.tsinghua.edu.cn/ubuntu}"
for comp in jammy jammy-updates jammy-security; do
  if [ ! -s "Packages-$comp.gz" ]; then
    curl -fsSL "$MIRROR/dists/$comp/main/binary-amd64/Packages.gz" -o "Packages-$comp.gz" \
      || curl -fsSL "http://archive.ubuntu.com/ubuntu/dists/$comp/main/binary-amd64/Packages.gz" -o "Packages-$comp.gz"
  fi
done

python3 - <<'PY'
import gzip, os, re, subprocess, sys
wanted = {'libc6', 'libc6-dev', 'linux-libc-dev', 'libssl-dev', 'libssl3'}
found = {}
for comp in ('jammy', 'jammy-updates', 'jammy-security'):
    p = f'Packages-{comp}.gz'
    if not os.path.exists(p):
        continue
    with gzip.open(p, 'rt', errors='replace') as fh:
        for block in fh.read().split('\n\n'):
            pkg = re.search(r'^Package: (.+)$', block, re.M)
            fn = re.search(r'^Filename: (.+)$', block, re.M)
            if pkg and fn and pkg.group(1) in wanted:
                found[pkg.group(1)] = fn.group(1)
missing = wanted - set(found)
if missing:
    sys.exit(f'索引中未找到包：{sorted(missing)}')
mirror = os.environ.get('UBUNTU_MIRROR', 'https://mirrors.tuna.tsinghua.edu.cn/ubuntu')
for pkg, fn in found.items():
    out = fn.rsplit('/', 1)[-1]
    if not os.path.exists(out):
        subprocess.run(['curl', '-fsSL', f'{mirror}/{fn}', '-o', out], check=True)
PY

for deb in "$DEBS"/*.deb; do
  dpkg-deb -x "$deb" "$SYS"
done

# 确保 loader 不被 sysroot 外的绝对符号链接引到宿主新版 glibc
rm -rf "$SYS/lib64"
mkdir -p "$SYS/lib64"
cp -L "$SYS/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2" "$SYS/lib64/ld-linux-x86-64.so.2"

cd "$ROOT"
export OPENSSL_INCLUDE_DIR="$SYS/usr/include"
export OPENSSL_LIB_DIR="$SYS/usr/lib/x86_64-linux-gnu"
export CFLAGS="--sysroot=$SYS -isystem $SYS/usr/include/x86_64-linux-gnu"
export CFLAGS_x86_64_unknown_linux_gnu="$CFLAGS"
unset PKG_CONFIG_SYSROOT_DIR PKG_CONFIG_LIBDIR

CARGO_TARGET_DIR="$OUT_TARGET" RUSTFLAGS=" \
  -C linker=cc \
  -C link-arg=-fuse-ld=bfd \
  -C link-arg=--sysroot=$SYS \
  -C link-arg=-Wl,-L,$SYS/lib/x86_64-linux-gnu \
  -C link-arg=-Wl,-L,$SYS/usr/lib/x86_64-linux-gnu \
  -C link-arg=-Wl,-rpath-link,$SYS/lib/x86_64-linux-gnu \
  -C link-arg=-Wl,-rpath-link,$SYS/usr/lib/x86_64-linux-gnu \
  -C link-arg=-Wl,-rpath-link,$(dirname "$(gcc -print-libgcc-file-name)") \
" cargo build --release --workspace --offline -j "${CARGO_BUILD_JOBS:-4}"

python3 "$ROOT/installer/audit/audit_glibc.py" --root "$OUT_TARGET/release" --target 2.35
echo "glibc 2.35 目标构建产物目录：$OUT_TARGET/release"
