#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Build the complete Mynux release + all installers and write a 6-artifact SHA256 manifest.

Produces:
  1. Mynux-<ver>-Windows.zip
  2. Mynux-<ver>-Linux.tar.gz
  3. Mynux-<ver>-Source.zip
  4. Mynux-Setup-<ver>.exe        (Inno Setup 6, from Windows zip)
  5. Mynux-Setup-<ver>.run        (self-extracting POSIX one-click Linux installer)
  6. mynux_<ver>_amd64.deb        (native Debian/Ubuntu package)
  +  Mynux-<ver>-SHA256.txt       (SHA-256 of all 6 artifacts)
"""
from __future__ import annotations

import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


def find_iscc() -> str | None:
    candidates = [
        Path(os.environ.get('LOCALAPPDATA', '')) / 'Programs' / 'Inno Setup 6' / 'ISCC.exe',
        Path(os.environ.get('ProgramFiles', '')) / 'Inno Setup 6' / 'ISCC.exe',
        Path(os.environ.get('ProgramFiles(x86)', '')) / 'Inno Setup 6' / 'ISCC.exe',
    ]
    for c in candidates:
        if c.is_file():
            return str(c)
    return shutil.which('iscc')


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument('--version', default='0.6.0')
    ap.add_argument('--linux-mirror', required=True)
    ap.add_argument('--linux-target-dir', default=None,
                    help='Linux build CARGO_TARGET_DIR; relative path is based on --linux-mirror')
    ap.add_argument('--iscc', default=None)
    ap.add_argument('--out-dir', default=None, help='输出目录，默认 D:/engineering/releases/<version>')
    ap.add_argument('--replace', action='store_true', help='显式覆盖同名发布产物')
    args = ap.parse_args()

    root = Path(__file__).resolve().parents[1]
    cargo_text = (root / 'Cargo.toml').read_text(encoding='utf-8')
    workspace_block = cargo_text.split('[workspace.package]', 1)[1].split('\n[', 1)[0]
    version_match = re.search(r'^version\s*=\s*"([^"]+)"\s*$', workspace_block, re.M)
    if not version_match:
        raise SystemExit('Cargo.toml [workspace.package] 缺少 version')
    expected_version = version_match.group(1)
    if args.version != expected_version:
        raise SystemExit(f'发布版本 {args.version} 与 Cargo workspace 版本 {expected_version} 不一致')
    desktop = Path(args.out_dir).resolve() if args.out_dir else Path(r'D:\engineering\releases') / args.version
    desktop.mkdir(parents=True, exist_ok=True)
    py = sys.executable

    package_cmd = [
        py, str(root / 'package-release.py'),
        '--version', args.version,
        '--linux-mirror', args.linux_mirror,
        '--output-dir', str(desktop),
        *(['--linux-target-dir', args.linux_target_dir]
          if args.linux_target_dir else []),
        '--release-approved',
    ]
    if args.replace:
        package_cmd.append('--replace')
    subprocess.run(package_cmd, check=True, cwd=root)

    expected_outputs = [
        desktop / f'Mynux-Setup-{args.version}.exe',
        desktop / f'Mynux-Setup-{args.version}.run',
        desktop / f'mynux_{args.version}_amd64.deb',
        desktop / f'Mynux-{args.version}-SHA256.txt',
    ]
    existing = [path for path in expected_outputs if path.exists()]
    if existing and not args.replace:
        raise SystemExit(f'发布产物已存在，未覆盖：{existing[0]}（显式传 --replace 才覆盖）')

    iscc = args.iscc or find_iscc()
    if not iscc:
        raise SystemExit('未找到 Inno Setup ISCC.exe，请用 --iscc 指定路径。')

    out_setup_dir = root / '.work' / 'all-installers-setup'
    subprocess.run([
        'powershell', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
        str(root / 'installer' / 'windows' / 'build_installer.ps1'),
        '-ReleaseZip', str(desktop / f'Mynux-{args.version}-Windows.zip'),
        '-Version', args.version,
        '-OutDir', str(out_setup_dir),
        '-IsccPath', iscc,
        *(['-Replace'] if args.replace else []),
    ], check=True, cwd=root)
    setup_target = desktop / f'Mynux-Setup-{args.version}.exe'
    if setup_target.exists() and not args.replace:
        raise SystemExit(f'安装器已存在，未覆盖：{setup_target}')
    shutil.copy2(out_setup_dir / f'Mynux-Setup-{args.version}.exe', setup_target)

    names = [
        f'Mynux-{args.version}-Windows.zip',
        f'Mynux-{args.version}-Linux.tar.gz',
        f'Mynux-{args.version}-Source.zip',
        f'Mynux-Setup-{args.version}.exe',
        f'Mynux-Setup-{args.version}.run',
        f'mynux_{args.version}_amd64.deb',
    ]
    lines = []
    for n in names:
        digest = hashlib.sha256((desktop / n).read_bytes()).hexdigest()
        lines.append(f'{digest}  {n}')
        print(f'{n}\t{digest}')
    (desktop / f'Mynux-{args.version}-SHA256.txt').write_text('\n'.join(lines) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
