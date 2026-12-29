#!/usr/bin/env python3
"""ELF 可执行文件 GLIBC 符号版本上限审计（I17）。

根因立场：Linux 成品若引用了目标环境更高版本的 GLIBC 符号（例如在 glibc 2.39
环境构建，却要跑在 Ubuntu 22.04 的 glibc 2.35 上），旧环境启动时会因找不到符号
而打 weak-version 警告甚至无法运行。**在测试比对 stderr 前过滤 ld.so 警告只是诊断
手段，不是根因修复**；真正的门禁是：逐 ELF 解析 `.gnu.version_r` 版本需求表，确认
引用到的最高 GLIBC 版本不超过目标环境上限。

本脚本不依赖 objdump/readelf，纯 Python 解析 ELF32/ELF64、小端/大端均可，
Windows 与 Linux 主机都能跑审计；被审计对象必须是 ELF 可执行文件或共享库。

用法：
    # 审计发布目录下的 mynux / mynuxc / bin 全部 ELF（默认目标 glibc 2.35）
    python audit_glibc.py --root /opt/mynux --target 2.35

    # 直接给文件清单
    python audit_glibc.py mynux mynuxc bin/mynux-perf

    # 机器可读输出
    python audit_glibc.py --root . --target 2.35 --json

退出码：
    0  所有 ELF 的最高 GLIBC 版本 <= 目标版本
    1  存在超限符号，或某个 ELF 无法解析（无法证明兼容，按失败处理）
    2  调用参数错误
"""
from __future__ import annotations

import argparse
import json
import os
import struct
import sys
from dataclasses import dataclass, field
from pathlib import Path
import re

ELF_MAGIC = b'\x7fELF'
SHT_GNU_VERNEED = 0x6FFFFFFE
SHT_GNU_VERSYM = 0x6FFFFFFF
SHT_DYNSYM = 0x0B
SHT_STRTAB = 0x03
SHT_DYNAMIC = 0x06
# ELF 符号绑定：STB_LOCAL=0, STB_GLOBAL=1, STB_WEAK=2
STB_WEAK = 2
# PT_DYNAMIC 条目标签
DT_NEEDED = 1
DT_RPATH = 15
DT_RUNPATH = 29

# 注入构建机 conda 前缀属于违规打包（运行期应链系统 libssl.so.3 / libcrypto.so.3）。
CONDA_PREFIX = '/opt/miniconda3'
# 标准系统库目录（Linux）；NEEDED 的 OpenSSL 运行库须能在这些目录解析。
STANDARD_LIB_DIRS = (
    '/lib', '/usr/lib',
    '/lib/x86_64-linux-gnu', '/usr/lib/x86_64-linux-gnu',
    '/lib64', '/usr/lib64', '/usr/local/lib',
)
SSL_SONAME_RE = re.compile(r'^lib(?:ssl|crypto)\.so(?:\.\d+)?$')

GLIBC_RE = re.compile(r'^GLIBC_(\d+)(?:\.(\d+))?(?:\.(\d+))?$')


def parse_version(text: str) -> tuple[int, int, int] | None:
    m = GLIBC_RE.match(text)
    if not m:
        return None
    return (int(m.group(1)), int(m.group(2) or 0), int(m.group(3) or 0))


@dataclass
class ElfAudit:
    path: Path
    is_elf: bool = False
    class_bits: int = 0
    max_glibc: tuple[int, int, int] | None = None
    required: list[str] = field(default_factory=list)
    # 强绑定（GLOBAL）与弱绑定（WEAK）未定义符号分别收集：弱引用在目标环境
    # 缺失时由库回退（如 Rust std 的 pidfd_spawnp 回退 fork/exec），不构成硬兼容阻塞。
    strong_required: list[str] = field(default_factory=list)
    weak_required: list[str] = field(default_factory=list)
    weak_max_glibc: tuple[int, int, int] | None = None
    # 动态段：NEEDED、RPATH、RUNPATH，以及审计发现的违规条目。
    needed: list[str] = field(default_factory=list)
    rpath: list[str] = field(default_factory=list)
    runpath: list[str] = field(default_factory=list)
    conda_rpath: list[str] = field(default_factory=list)
    ssl_missing: list[str] = field(default_factory=list)
    error: str = ''

    @property
    def status(self) -> str:
        if self.error:
            return 'error'
        if not self.is_elf:
            return 'skip'
        if self.max_glibc is None:
            return 'no-requirements'
        return 'ok'


def _unpack(data: bytes, offset: int, fmt: str, little: bool) -> int:
    endian = '<' if little else '>'
    return struct.unpack_from(endian + fmt, data, offset)[0]


def _read_str(data: bytes, offset: int) -> str:
    end = data.find(b'\x00', offset)
    if end < 0:
        end = len(data)
    return data[offset:end].decode('utf-8', errors='replace')


def parse_elf(data: bytes) -> ElfAudit:
    """解析单个 ELF 的版本需求，返回审计结果（不做阈值比较）。"""
    audit = ElfAudit(path=Path('?'))
    if len(data) < 16 or data[:4] != ELF_MAGIC:
        return audit
    audit.is_elf = True
    ei_class = data[4]   # 1=32, 2=64
    ei_data = data[5]    # 1=little, 2=big
    little = ei_data == 1
    audit.class_bits = 32 if ei_class == 1 else 64

    if ei_class == 2:
        e_shoff = _unpack(data, 0x28, 'Q', little)
        e_shentsize = _unpack(data, 0x3A, 'H', little)
        e_shnum = _unpack(data, 0x3C, 'H', little)
        e_shstrndx = _unpack(data, 0x3E, 'H', little)
        sh_name_off, sh_type_off, sh_off_off, sh_size_off, sh_link_off = (
            0x00, 0x04, 0x18, 0x20, 0x28)
    elif ei_class == 1:
        e_shoff = _unpack(data, 0x20, 'I', little)
        e_shentsize = _unpack(data, 0x2E, 'H', little)
        e_shnum = _unpack(data, 0x30, 'H', little)
        e_shstrndx = _unpack(data, 0x32, 'H', little)
        sh_name_off, sh_type_off, sh_off_off, sh_size_off, sh_link_off = (
            0x00, 0x04, 0x10, 0x14, 0x18)
    else:
        audit.error = f'未知 EI_CLASS={ei_class}'
        return audit

    if e_shoff == 0 or e_shnum == 0:
        audit.error = '缺少节头表（无法解析版本需求）；静态链接请改用 musl 方案核对'
        return audit

    sections = []
    for i in range(e_shnum):
        base = e_shoff + i * e_shentsize
        sections.append({
            'name': _unpack(data, base + sh_name_off, 'I', little),
            'type': _unpack(data, base + sh_type_off, 'I', little),
            'off': _unpack(data, base + sh_off_off, 'I' if ei_class == 1 else 'Q', little),
            'size': _unpack(data, base + sh_size_off, 'I' if ei_class == 1 else 'Q', little),
            'link': _unpack(data, base + sh_link_off, 'I', little),
        })

    def dynstr_for(section: dict) -> bytes:
        link = section['link']
        if 0 <= link < len(sections):
            s = sections[link]
            return data[s['off']:s['off'] + s['size']]
        return b''

    # 动态段：NEEDED 依赖、RPATH / RUNPATH（用于 conda 注入与 OpenSSL 解析审计）。
    needed: list[str] = []
    rpath: list[str] = []
    runpath: list[str] = []
    dynsec = next((s for s in sections if s['type'] == SHT_DYNAMIC), None)
    if dynsec is not None:
        dynstr = dynstr_for(dynsec)
        entsize = 16 if ei_class == 2 else 8
        val_off = 8 if ei_class == 2 else 4
        width = 'Q' if ei_class == 2 else 'I'
        off = dynsec['off']
        end = off + dynsec['size']
        while off + entsize <= end:
            d_tag = _unpack(data, off, width, little)
            d_val = _unpack(data, off + val_off, width, little)
            if d_tag == DT_NEEDED:
                needed.append(_read_str(dynstr, d_val))
            elif d_tag == DT_RPATH:
                rpath.append(_read_str(dynstr, d_val))
            elif d_tag == DT_RUNPATH:
                runpath.append(_read_str(dynstr, d_val))
            off += entsize
    audit.needed = needed
    audit.rpath = rpath
    audit.runpath = runpath

    # verneed 版本索引 -> 版本名（aux vna_other 即 .gnu.version 引用的版本号）。
    version_by_index: dict[int, str] = {}
    versions: set[str] = set()
    for section in sections:
        if section['type'] != SHT_GNU_VERNEED:
            continue
        dynstr = dynstr_for(section)
        if not dynstr:
            continue
        v = section['off']
        v_end = section['off'] + section['size']
        while v < v_end:
            vn_cnt = _unpack(data, v + 2, 'H', little)
            vn_aux = _unpack(data, v + 8, 'I', little)
            vn_next = _unpack(data, v + 12, 'I', little)
            a = v + vn_aux
            for _ in range(vn_cnt):
                vna_other = _unpack(data, a + 6, 'H', little)
                vna_name = _unpack(data, a + 8, 'I', little)
                vna_next = _unpack(data, a + 12, 'I', little)
                name = _read_str(dynstr, vna_name)
                version_by_index[vna_other] = name
                if GLIBC_RE.match(name):
                    versions.add(name)
                a += vna_next
            if vn_next == 0:
                break
            v += vn_next

    # 逐 dynsym 判定绑定：只统计未定义（st_shndx==0）外部符号；WEAK 单独归类。
    strong: set[str] = set()
    weak: set[str] = set()
    dynsym_sec = next((s for s in sections if s['type'] == SHT_DYNSYM), None)
    versym_sec = next((s for s in sections if s['type'] == SHT_GNU_VERSYM), None)
    if dynsym_sec is not None and versym_sec is not None:
        dynstr = dynstr_for(dynsym_sec)
        symsize = 24 if ei_class == 2 else 16
        symbuf = data[dynsym_sec['off']:dynsym_sec['off'] + dynsym_sec['size']]
        versym = data[versym_sec['off']:versym_sec['off'] + versym_sec['size']]
        for i in range(len(symbuf) // symsize):
            off = i * symsize
            st_name = _unpack(symbuf, off, 'I', little)
            st_info = symbuf[off + 4]
            st_shndx = _unpack(symbuf, off + 6, 'H', little)
            if st_shndx != 0:
                continue
            if i * 2 + 1 >= len(versym):
                continue
            vi = _unpack(versym, i * 2, 'H', little) & 0x7FFF
            ver = version_by_index.get(vi)
            if not ver or not GLIBC_RE.match(ver):
                continue
            if (st_info >> 4) == STB_WEAK:
                weak.add(ver)
            else:
                strong.add(ver)

    audit.required = sorted(versions)
    audit.strong_required = sorted(strong)
    audit.weak_required = sorted(weak)
    strong_parsed = [p for p in (parse_version(x) for x in strong) if p]
    weak_parsed = [p for p in (parse_version(x) for x in weak) if p]
    if strong_parsed:
        audit.max_glibc = max(strong_parsed)
    if weak_parsed:
        audit.weak_max_glibc = max(weak_parsed)
    return audit


def evaluate_dynamic(audit: ElfAudit) -> None:
    """动态段审计：conda RPATH/RUNPATH 注入、OpenSSL 运行库标准目录解析。"""
    audit.conda_rpath = [
        p for p in (*audit.rpath, *audit.runpath) if CONDA_PREFIX in p
    ]
    if os.name != 'posix':
        return  # 非 Linux 主机无法核对系统库目录，跳过存在性校验（不阻塞）。
    for soname in audit.needed:
        if not SSL_SONAME_RE.match(soname):
            continue
        if not any((Path(d) / soname).is_file() for d in STANDARD_LIB_DIRS):
            audit.ssl_missing.append(soname)


def scan_file(path: Path) -> ElfAudit:
    audit = ElfAudit(path=path)
    try:
        data = path.read_bytes()
    except OSError as exc:
        audit.error = f'读取失败: {exc}'
        return audit
    result = parse_elf(data)
    result.path = path
    evaluate_dynamic(result)
    return result


def collect_targets(root: Path | None, files: list[Path]) -> list[Path]:
    targets: list[Path] = []
    if root is not None:
        # 根目录下无扩展名的可执行入口（mynux/mynuxc 及次要命令入口）。
        for p in sorted(root.iterdir()):
            if p.is_file() and p.suffix == '':
                targets.append(p)
        bindir = root / 'bin'
        if bindir.is_dir():
            targets.extend(p for p in sorted(bindir.rglob('*')) if p.is_file())
    targets.extend(files)
    # 去重，保持顺序
    seen = set()
    out = []
    for p in targets:
        key = str(p.resolve())
        if key not in seen:
            seen.add(key)
            out.append(p)
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description='ELF GLIBC 符号版本上限审计')
    parser.add_argument('--root', type=Path, help='发布目录（审计 mynux/mynuxc/bin 下 ELF）')
    parser.add_argument('--target', default='2.35', metavar='VER',
                        help='目标环境最高 GLIBC 版本，默认 2.35（Ubuntu 22.04）')
    parser.add_argument('--json', action='store_true', help='输出 JSON')
    parser.add_argument('files', nargs='*', type=Path, help='额外的 ELF 文件清单')
    args = parser.parse_args(argv)

    target = parse_version('GLIBC_' + args.target)
    if target is None:
        print(f'目标版本无法解析: {args.target}', file=sys.stderr)
        return 2
    if args.root is None and not args.files:
        parser.error('至少提供 --root 或文件清单')

    targets = collect_targets(args.root, args.files)
    if not targets:
        print('未找到任何待审计文件', file=sys.stderr)
        return 1

    results: list[ElfAudit] = []
    exceeded: list[ElfAudit] = []
    for path in targets:
        result = scan_file(path)
        results.append(result)
        over_glibc = (result.is_elf and result.max_glibc is not None
                      and result.max_glibc > target)
        if result.error or over_glibc or result.conda_rpath or result.ssl_missing:
            exceeded.append(result)

    if args.json:
        payload = {
            'target': '.'.join(map(str, target)),
            'results': [
                {
                    'path': str(r.path),
                    'status': r.status,
                    'class_bits': r.class_bits,
                    'max_glibc': '.'.join(map(str, r.max_glibc)) if r.max_glibc else None,
                    'required': r.required,
                    'strong_required': r.strong_required,
                    'weak_required': r.weak_required,
                    'weak_max_glibc': '.'.join(map(str, r.weak_max_glibc)) if r.weak_max_glibc else None,
                    'needed': r.needed,
                    'rpath': r.rpath,
                    'runpath': r.runpath,
                    'conda_rpath': r.conda_rpath,
                    'ssl_missing': r.ssl_missing,
                    'error': r.error,
                }
                for r in results
            ],
            'exceeded': [str(r.path) for r in exceeded],
        }
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        tgt = '.'.join(map(str, target))
        print(f'目标 GLIBC 上限: GLIBC_{tgt}')
        for r in results:
            if not r.is_elf:
                print(f'  [skip] {r.path.name}（非 ELF，可能是 Windows PE）')
                continue
            if r.error:
                print(f'  [error] {r.path.name}: {r.error}')
                continue
            if r.max_glibc is None:
                weak_note = ''
                if r.weak_required:
                    wmx = '.'.join(map(str, r.weak_max_glibc))
                    weak_note = f'（弱引用 GLIBC_{wmx}，缺失时回退，不阻塞）'
                line = f'  [ok] {r.path.name}: 无强绑定 GLIBC 版本需求 {weak_note}'
            else:
                mx = '.'.join(map(str, r.max_glibc))
                line = f'  [    ] {r.path.name}: 最高 GLIBC_{mx}  需求={", ".join(r.strong_required)}'
                if r.weak_required:
                    wmx = '.'.join(map(str, r.weak_max_glibc))
                    line += f'；弱引用={", ".join(r.weak_required)}（最高 GLIBC_{wmx}，缺失时回退）'
            if r.conda_rpath:
                line += f'；违规 conda RPATH/RUNPATH={", ".join(r.conda_rpath)}'
            if r.ssl_missing:
                line += f'；OpenSSL 运行库未在标准目录解析={", ".join(r.ssl_missing)}'
            flag = 'OK ' if not (r.conda_rpath or r.ssl_missing) else 'OVER'
            if r.max_glibc is not None and r.max_glibc > target:
                flag = 'OVER'
            print(line.replace('[    ]', f'[{flag}]'))
        if exceeded:
            print(f'\n审计失败：{len(exceeded)} 个文件超过 GLIBC_{tgt} 上限、注入 conda 路径、'
                  f'OpenSSL 运行库缺失或无法解析')
        else:
            print(f'\n审计通过：全部 ELF 未超过 GLIBC_{tgt} 上限，无 conda RPATH/RUNPATH 注入')

    return 1 if exceeded else 0


if __name__ == '__main__':
    sys.exit(main())
