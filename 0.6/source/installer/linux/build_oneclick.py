#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Build one-click Linux installers from a staged Mynux release tar.gz:

  1) Mynux-Setup-<ver>.run : self-extracting POSIX shell installer (user/system scope,
     automatic PATH block, manifest uninstall via --uninstall).
  2) mynux_<ver>_amd64.deb : Debian/Ubuntu binary package (pure-Python ar + tar builder),
     installing into /usr/lib/mynux with /usr/bin/mynux symlink and clean dpkg uninstall.

Usage:
    python installer/linux/build_oneclick.py --tarball /path/Mynux-0.6.0-Linux.tar.gz --version 0.6.0 --out /path/outdir
"""
from __future__ import annotations

import argparse
import gzip
import re
import subprocess
import io
import os
from pathlib import Path
import tarfile
import time
import zipfile  # noqa: F401 (kept for API symmetry, unused)


RUN_HEADER_TEMPLATE = r'''#!/bin/sh
# Mynux {version} Linux 一键安装引导程序（自解压单文件，无需解压工具目录）
#
# 默认（直接执行 ./Mynux-Setup-{version}.run）：
#   安装到当前用户 ~/.local，自动追加 PATH 托管块到 ~/.bashrc，无需 root。
# 常用参数：
#   --yes, -y                 跳过确认提示（非交互/脚本安装）
#   --prefix DIR              指定安装前缀（默认 user 为 ~/.local，system 为 /usr/local）
#   --scope user|system       安装范围（默认 user；system 需要 root 或 sudo）
#   --uninstall               一键卸载（按安装清单移除文件与 PATH 托管块）
#   --no-desktop              不创建桌面快捷方式
#   -h, --help                显示帮助
#
# 安装后立即可用（新终端自动生效；当前终端可执行 export PATH="$HOME/.local/bin:$PATH"）：
#   mynux --version
#   mynux run <file.mynux>
# 卸载：
#   ./Mynux-Setup-{version}.run --uninstall --yes

set -eu

SELF="$0"
VERSION="{version}"

ACTION="install"
SCOPE="user"
PREFIX=""
YES=0
NO_DESKTOP=0
UPDATE_PATH=1

usage() {{
  sed -n '2,22p' "$SELF"
  exit 0
}}

while [ $# -gt 0 ]; do
  case "$1" in
    --yes|-y) YES=1; shift ;;
    --uninstall) ACTION="uninstall"; UPDATE_PATH=1; shift ;;
    --prefix) [ $# -ge 2 ] || {{ echo "--prefix 需要参数" >&2; exit 2; }}; PREFIX="$2"; shift 2 ;;
    --scope) [ $# -ge 2 ] || {{ echo "--scope 需要参数" >&2; exit 2; }}; SCOPE="$2"; shift 2 ;;
    --no-desktop) NO_DESKTOP=1; shift ;;
    -h|--help) usage ;;
    *) echo "未知参数: $1（用 --help 查看用法）" >&2; exit 2 ;;
  esac
done

[ "$SCOPE" = "user" ] || [ "$SCOPE" = "system" ] || {{ echo "--scope 只能是 user 或 system" >&2; exit 2; }}
if [ -z "$PREFIX" ]; then
  if [ "$SCOPE" = "system" ]; then PREFIX="/usr/local"; else PREFIX="${{HOME}}/.local"; fi
fi

if [ "$ACTION" = "install" ] && [ "$SCOPE" = "user" ] && [ "$UPDATE_PATH" -eq 1 ] && [ "$YES" -eq 0 ] && [ -t 0 ]; then
  printf '将安装 Mynux %s 到 %s（写入 ~/.bashrc 的 PATH 托管块），继续？[Y/n] ' "$VERSION" "$PREFIX"
  read -r ans || ans="Y"
  case "$ans" in n|N|no|NO) echo "已取消。"; exit 0 ;; esac
fi

ARCHIVE_LINE=$(awk '/^__MYNUX_ARCHIVE_BELOW__$/ {{print NR + 1; exit 0;}}' "$SELF")
[ -n "$ARCHIVE_LINE" ] || {{ echo "自解压包损坏：找不到内嵌负载标记" >&2; exit 1; }}

TMP=$(mktemp -d "${{TMPDIR:-/tmp}}/mynux-setup-run-XXXXXX")
trap 'rm -rf "$TMP"' EXIT HUP INT TERM

# 提取内嵌的原始 tar.gz payload（逐字节原样，供标准 install.sh 校验与解包）
tail -n +"$ARCHIVE_LINE" "$SELF" > "$TMP/payload.tar.gz"
tar -xzf "$TMP/payload.tar.gz" -C "$TMP"

STAGE="$TMP/Mynux-${VERSION}-Linux"
[ -f "$STAGE/installer/linux/install.sh" ] || {{ echo "负载结构不完整：缺少 install.sh" >&2; exit 1; }}

if [ "$ACTION" = "uninstall" ]; then
  echo "[mynux-setup] 正在卸载 Mynux（前缀 $PREFIX）..."
  cd /
  sh "$STAGE/installer/linux/uninstall.sh" --scope "$SCOPE" --prefix "$PREFIX" --yes
  echo "[mynux-setup] 卸载完成。"
  exit 0
fi

echo "[mynux-setup] 正在安装 Mynux $VERSION 到 $PREFIX（范围：$SCOPE）..."
DESK_ARG=""
[ "$NO_DESKTOP" -eq 1 ] && DESK_ARG="--no-desktop"
sh "$STAGE/installer/linux/install.sh" \
  --release "$TMP/payload.tar.gz" \
  --scope "$SCOPE" \
  --prefix "$PREFIX" \
  $( [ "$UPDATE_PATH" -eq 1 ] && printf '%s' "--update-path" ) \
  $( [ "$NO_DESKTOP" -eq 1 ] && printf '%s' "--no-desktop" )

echo "[mynux-setup] 安装完成，正在运行快速自检..."
"$PREFIX/bin/mynux" --version | head -n 1
echo "[mynux-setup] 你可以立即执行："
echo "    export PATH=\"$PREFIX/bin:\$PATH\""
echo "    mynux run <你的程序.mynux>"
echo "[mynux-setup] 一键卸载：$SELF --uninstall --yes"
exit 0

__MYNUX_ARCHIVE_BELOW__
'''


def _tar_bytes_from_files(entries: list[tuple[str, bytes | None, int, str]]) -> bytes:
    """Build deterministic GNU tar.gz bytes.
    entries: (arcname, content(None=directory/symlink), mode, linkname)
    """
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode='w', format=tarfile.GNU_FORMAT) as tf:
        for name, content, mode, linkname in entries:
            info = tarfile.TarInfo(name)
            info.mode = mode
            info.uid = 0
            info.gid = 0
            info.uname = 'root'
            info.gname = 'root'
            info.mtime = 0
            if linkname:
                info.type = tarfile.SYMTYPE
                info.linkname = linkname
                info.size = 0
                tf.addfile(info)
            elif content is None:
                info.type = tarfile.DIRTYPE
                info.mode = mode | 0o755
                tf.addfile(info)
            else:
                info.size = len(content)
                tf.addfile(info, io.BytesIO(content))
    out = io.BytesIO()
    # Deterministic gzip header (mtime=0, filename='')
    with gzip.GzipFile(filename='', mode='wb', fileobj=out, mtime=0, compresslevel=9) as gz:
        gz.write(raw.getvalue())
    return out.getvalue()


def _ar_entry(name: str, data: bytes) -> bytes:
    # ar member header: name(16) date(12) uid(6) gid(6) mode(8, octal text) size(10) "`\n"(2) = 60 bytes
    hdr = f'{name:<16}{0:<12}{0:<6}{0:<6}{100644:<8}{len(data):<10}`\n'
    assert len(hdr) == 60, (len(hdr), hdr)
    body = data if len(data) % 2 == 0 else data + b'\n'
    return hdr.encode('ascii') + body


def build_deb(tarball: Path, version: str, out_dir: Path) -> Path:
    lib_entries: list[tuple[str, bytes | None, int, str]] = []
    lib_prefixes = ('usr/',)
    dirs_to_add = {
        './', './usr/', './usr/bin/', './usr/lib/', './usr/lib/mynux/',
        './usr/share/', './usr/share/doc/', './usr/share/doc/mynux/',
    }
    with tarfile.open(tarball, 'r:gz') as tf:
        top = None
        for m in tf.getmembers():
            parts = m.name.split('/', 1)
            if len(parts) == 1:
                continue
            if top is None:
                top = parts[0]
            rel = parts[1]
            if rel in ('mynux', 'mynuxc', 'mynux.toml') or rel.startswith(
                ('bin/', 'app/', 'examples/', 'tests/', 'docs/')
            ):
                src = tf.extractfile(m) if m.isfile() else None
                content = src.read() if src is not None else None
                mode = 0o755 if (m.mode & 0o111) or not m.isdir() else 0o755
                dest = f'./usr/lib/mynux/{rel}'
                dirs_to_add.add('./usr/lib/mynux/')
                cur = rel.rsplit('/', 1)[0] if '/' in rel else ''
                while cur:
                    dirs_to_add.add(f'./usr/lib/mynux/{cur}/')
                    cur = cur.rsplit('/', 1)[0] if '/' in cur else ''
                if m.isdir():
                    lib_entries.append((dest + '/', None, 0o755, ''))
                elif content is not None:
                    if dest.endswith('.exe'):
                        continue
                    lib_entries.append((dest, content, 0o755 if (m.mode & 0o111 or not rel.startswith(('app', 'docs', 'tests', 'examples')) or rel.endswith(('.mynux', '.stdout', '.stderr', '.exit'))) else 0o644, ''))

    all_lib = [(d, None, 0o755, '') for d in sorted(dirs_to_add)] + sorted(lib_entries, key=lambda x: x[0])
    all_lib.append(('./usr/bin/mynux', '', 0o777, '../lib/mynux/mynux'))
    all_lib.append(('./usr/bin/mynuxc', '', 0o777, '../lib/mynux/mynux'))
    data_tar = _tar_bytes_from_files(all_lib)

    installed_size_kb = sum(len(c) for _, c, _, l in lib_entries if c) // 1024
    control_txt = (
        'Package: mynux\n'
        f'Version: {version}\n'
        'Section: devel\n'
        'Priority: optional\n'
        'Architecture: amd64\n'
        'Maintainer: Mynux Project <mynux-dev@local.invalid>\n'
        f'Installed-Size: {installed_size_kb}\n'
        'Depends: libc6 (>= 2.34), libssl3 (>= 3.0.0), libgcc-s1\n'
        'Description: Mynux command-first programming language (0.6.0)\n'
        ' Mynux keeps Linux command syntax intact and adds variables, functions,\n'
        ' classes, modules, VM/native backends, pure-compute AOT (mynux aot), crawler\n'
        ' stdlib (std.crawl / mynux crawl), package manager (mynux pkg) and LSP/tools.\n'
    ).encode('utf-8')
    postrm = (
        '#!/bin/sh\n'
        'set -e\n'
        'if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then\n'
        '  rm -rf /usr/lib/mynux\n'
        '  rm -f /usr/bin/mynux /usr/bin/mynuxc\n'
        'fi\n'
        'exit 0\n'
    ).encode('utf-8')
    control_tar = _tar_bytes_from_files([
        ('./', None, 0o755, ''),
        ('./control', control_txt, 0o644, ''),
        ('./postrm', postrm, 0o755, ''),
    ])

    deb_path = out_dir / f'mynux_{version}_amd64.deb'
    deb_path.write_bytes(
        b'!<arch>\n'
        + _ar_entry('debian-binary', b'2.0\n')
        + _ar_entry('control.tar.gz', control_tar)
        + _ar_entry('data.tar.gz', data_tar)
    )
    return deb_path


def build_run(tarball: Path, version: str, out_dir: Path) -> Path:
    header = RUN_HEADER_TEMPLATE.replace('{version}', version).replace('{{', '{').replace('}}', '}').encode('utf-8')
    payload = tarball.read_bytes()
    run_path = out_dir / f'Mynux-Setup-{version}.run'
    run_path.write_bytes(header + payload)
    run_path.chmod(0o755)
    return run_path


def validate_release_tarball(tarball: Path, version: str) -> None:
    expected_root = f'Mynux-{version}-Linux'
    with tarfile.open(tarball, 'r:gz') as tf:
        names = {m.name for m in tf.getmembers()}
    if not any(name == expected_root or name.startswith(expected_root + '/')
               for name in names):
        raise SystemExit(f'Linux 归档不含预期根目录 {expected_root}: {tarball}')
    with tarfile.open(tarball, 'r:gz') as tf:
        member = tf.extractfile(f'{expected_root}/mynux')
        if member is None:
            raise SystemExit(f'Linux 归档缺少 {expected_root}/mynux')
        content = member.read()
    if not re.search(rb'(?<![0-9.])' + re.escape(version.encode('ascii')) + rb'(?![0-9.])', content):
        raise SystemExit(f'Linux 归档中的 mynux 未嵌入版本 {version}')


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument('--tarball', required=True)
    ap.add_argument('--version', required=True)
    ap.add_argument('--out', required=True)
    ap.add_argument('--replace', action='store_true', help='显式覆盖同名安装器')
    args = ap.parse_args()
    tarball = Path(args.tarball).resolve()
    if tarball.name != f'Mynux-{args.version}-Linux.tar.gz':
        raise SystemExit(
            f'Linux 归档名与版本不匹配：期望 Mynux-{args.version}-Linux.tar.gz，实际 {tarball.name}')
    validate_release_tarball(tarball, args.version)
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    targets = [out / f'Mynux-Setup-{args.version}.run',
               out / f'mynux_{args.version}_amd64.deb']
    existing = [path for path in targets if path.exists()]
    if existing and not args.replace:
        raise SystemExit(f'安装器已存在，未覆盖：{existing[0]}')
    r = build_run(tarball, args.version, out)
    d = build_deb(tarball, args.version, out)
    print(r)
    print(d)


if __name__ == '__main__':
    main()
