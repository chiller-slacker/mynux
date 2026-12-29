"""Package a frozen Mynux release without overwriting older releases.

Run after the final Windows/Linux builds and the four reviewed Word documents exist:
    python package-release.py --version 0.4.0

发布门禁（不写死用例数量）：
  * staging 自检：Windows / Linux 两套 staging 都必须包含 app/（尤其 app/utils.mynux），
    关键文件存在、非空；Linux 可执行位必须置位。
  * 归档自检：重新打开生成的 zip / tar.gz，复核关键条目与 Linux 可执行位。
  * 测试门禁（可选 --run-tests）：解析 `测试汇总：通过 N，失败 F，跳过 S` 汇总行，
    要求 passed > 0、failed == 0、skipped == 0、退出码 0；--expected-tests N 可由
    调用者传入期望通过数，传入时 passed 必须等于 N。未传 --expected-tests 时不校验总数。
"""
from __future__ import annotations

import argparse
import hashlib
import os
import re
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile

DOCS = (
    'Mynux语言设计实现与优化详录.docx',
    'Mynux语言用户与AI使用指南.docx',
    'Mynux语言总体大纲.docx',
    'Mynux实时进度与续作交接.docx',
)
SKIP_DIRS = {'.git', '.work', 'target', '__pycache__', '文档归档'}

# ---- staging / archive 关键条目（相对 staging 根目录） ------------------------

# Windows：目录条目以 '/' 结尾，文件条目逐一体积/存在性检查。
WINDOWS_FILES = (
    'mynux.exe',
    'mynuxc.exe',
    'mynux.cmd',
    'mynux.ps1',
    'mynux.toml',
    'app/main.mynux',
    'app/utils.mynux',
)
WINDOWS_DIRS = (
    'bin/posix',
    'examples',
    'tests',
    'docs',
)
WINDOWS_OPTIONAL_FILES = (
    'bin/mynux-perf.exe',
    'bin/mynux-bench.exe',
)
# Linux：必须置可执行位的 ELF 入口。
LINUX_FILES = (
    'mynux',
    'mynuxc',
    'app/main.mynux',
    'app/utils.mynux',
    'installer/linux/install.sh',
    'installer/linux/uninstall.sh',
    'installer/linux/install_common.sh',
    'installer/audit/audit_glibc.py',
)
LINUX_DIRS = (
    'examples',
    'tests',
    'docs',
    'installer/linux',
    'installer/audit',
)
LINUX_OPTIONAL_FILES = (
    'bin/mynux-perf',
    'bin/mynux-bench',
)
LINUX_EXEC = ('mynux', 'mynuxc', 'bin/mynux-perf', 'bin/mynux-bench',
              'installer/linux/install.sh', 'installer/linux/uninstall.sh',
              'installer/linux/install_common.sh',
              'installer/audit/verify_ubuntu2204.sh')

# 与 crates/mynuxc/src/main.rs cmd_test 的汇总输出保持一致：
#   测试汇总：通过 N，失败 0，跳过 0
SUMMARY_RE = re.compile(
    r'测试汇总：通过\s*(?P<passed>\d+)\s*，失败\s*(?P<failed>\d+)\s*，'
    r'跳过\s*(?P<skipped>\d+)'
)


# ---- 测试汇总解析与门禁 ------------------------------------------------------

def parse_test_summary(text: str) -> dict | None:
    """从测试输出中解析汇总行；找不到返回 None。"""
    match = SUMMARY_RE.search(text)
    if not match:
        return None
    return {
        'passed': int(match.group('passed')),
        'failed': int(match.group('failed')),
        'skipped': int(match.group('skipped')),
    }


def gate_test_run(rc: int, summary: dict | None,
                  expected: int | None = None) -> list[str]:
    """返回门禁问题列表；空列表表示通过。

    硬性要求：退出码 0、passed > 0、failed == 0、skipped == 0。
    expected 非 None 时，passed 还必须等于 expected（调用者传入期望用例数）。
    """
    problems: list[str] = []
    if rc != 0:
        problems.append(f'测试退出码为 {rc}，要求 0')
    if summary is None:
        problems.append('输出中找不到 `测试汇总：通过 N，失败 F，跳过 S` 汇总行')
        return problems
    if summary['passed'] <= 0:
        problems.append(f"通过数为 {summary['passed']}，要求 > 0")
    if summary['failed'] != 0:
        problems.append(f"失败数为 {summary['failed']}，要求 0")
    if summary['skipped'] != 0:
        problems.append(f"跳过数为 {summary['skipped']}，要求 0")
    if expected is not None and summary['passed'] != expected:
        problems.append(
            f"通过数 {summary['passed']} 与期望数 {expected} 不一致")
    return problems


# ---- staging 自检 ------------------------------------------------------------

def _require_files(stage: Path, files: tuple[str, ...], platform: str,
                    problems: list[str]) -> None:
    for rel in files:
        entry = stage / rel
        if not entry.is_file():
            problems.append(f'[{platform}] 缺少文件：{rel}')
        elif entry.stat().st_size == 0:
            problems.append(f'[{platform}] 文件为空：{rel}')


def _require_dirs(stage: Path, dirs: tuple[str, ...], platform: str,
                  problems: list[str]) -> None:
    for rel in dirs:
        entry = stage / rel
        if not entry.is_dir():
            problems.append(f'[{platform}] 缺少目录：{rel}')


def verify_staging(stage: Path, platform: str) -> None:
    """检查 staging 关键文件、目录与 Linux 可执行位；任一问题即退出。"""
    problems: list[str] = []
    if platform == 'windows':
        _require_files(stage, WINDOWS_FILES, platform, problems)
        _require_dirs(stage, WINDOWS_DIRS, platform, problems)
        for rel in WINDOWS_OPTIONAL_FILES:
            if not (stage / rel).exists():
                problems.append(f'[{platform}] 可选入口缺失：{rel}')
        posix = stage / 'bin' / 'posix'
        if posix.is_dir() and not any(posix.iterdir()):
            problems.append('[windows] bin/posix 为空（缺少随附 POSIX 命令）')
    elif platform == 'linux':
        _require_files(stage, LINUX_FILES, platform, problems)
        _require_dirs(stage, LINUX_DIRS, platform, problems)
        for rel in LINUX_OPTIONAL_FILES:
            if not (stage / rel).exists():
                problems.append(f'[{platform}] 可选入口缺失：{rel}')
        # Windows 的 NTFS stat 不保存 POSIX 可执行位；在 Windows 打包时由
        # 下方 tar filter 明确写入，并在 verify_linux_archive 再验收。
        if os.name != 'nt':
            for rel in LINUX_EXEC:
                entry = stage / rel
                if entry.is_file() and not (entry.stat().st_mode & stat.S_IXUSR):
                    problems.append(f'[{platform}] 缺少可执行位：{rel}')
    else:
        raise ValueError(f'未知平台：{platform}')
    if problems:
        raise SystemExit('staging 自检失败：\n  - ' + '\n  - '.join(problems))


# ---- 打包辅助 ----------------------------------------------------------------

def add_zip_file(zf: zipfile.ZipFile, src: Path, arcname: str) -> None:
    zf.write(src, arcname)


def add_tree_zip(zf: zipfile.ZipFile, root: Path, source: Path, prefix: str,
                 source_only: bool = False) -> None:
    for path in sorted(source.rglob('*')):
        rel = path.relative_to(source)
        if any(part in SKIP_DIRS for part in rel.parts):
            continue
        if path.is_dir():
            continue
        if path.suffix.lower() == '.docx' and path.name not in DOCS:
            continue
        if source_only and (path.name in {'mynux.exe', 'mynuxc.exe'} or
                            (rel.parts[:1] == ('bin',) and path.suffix == '.exe')):
            continue
        add_zip_file(zf, path, f'{prefix}/{rel.as_posix()}')


def copy_docs(destination: Path, docs_dir: Path) -> None:
    out = destination / 'docs'
    out.mkdir(parents=True, exist_ok=True)
    for name in DOCS:
        shutil.copy2(docs_dir / name, out / name)


def write_quickstart(path: Path, version: str, platform: str) -> None:
    if platform == 'windows':
        text = f'''Mynux {version} Windows\n\n图形安装：运行随版本发布的 Mynux-Setup-{version}.exe；建议勾选 PATH、examples、tests、docs。\n\n压缩包免安装运行时必须完整保留本目录，尤其 bin\\posix。\n\n.\\mynux.cmd --version\n.\\mynux.cmd run examples\\hello.mynux\n.\\mynux.cmd vm examples\\vm_fib.mynux\n.\\mynux.cmd native examples\\vm_fib.mynux\n.\\mynux.cmd test\n\nnative 只加速可证明的纯计算子集；Unsupported 自动回退完整 tree。\n四份主文档位于 docs\\。\n'''
    else:
        text = f'''Mynux {version} Linux\n\n免安装运行：\n./mynux --version\n./mynux run examples/hello.mynux\n./mynux vm examples/vm_fib.mynux\n./mynux vm --max-steps 20000000 examples/vm_fib.mynux\n./mynux native --explain examples/vm_fib.mynux\n./mynux test\n\n引导安装（默认仅当前用户，写入 ~/.local）：\n./installer/linux/install.sh --release ../Mynux-{version}-Linux.tar.gz --update-path\n卸载：\n~/.local/share/mynux/installer/linux/uninstall.sh --yes\n\nnative 只加速可证明的纯计算子集；Unsupported 自动回退完整 tree。\n四份主文档位于 docs/。\n'''
    path.write_text(text, encoding='utf-8')


def _copy_app(stage: Path, canonical: Path, mirror: Path | None) -> None:
    """把 app/ 纳入 staging；优先镜像副本，缺失时回退规范根目录。"""
    src = canonical / 'app'
    if mirror is not None and (mirror / 'app').is_dir():
        src = mirror / 'app'
    shutil.copytree(src, stage / 'app')


# ---- 各平台 staging -----------------------------------------------------------

def make_windows(root: Path, work: Path, docs: Path, version: str,
                 output: Path) -> Path:
    stage = work / f'Mynux-{version}-Windows'
    stage.mkdir(parents=True)
    release = root / 'target' / 'release'
    for name in ('mynux.exe', 'mynuxc.exe'):
        src = release / name
        if not src.exists() and name == 'mynuxc.exe':
            src = release / 'mynux.exe'
        shutil.copy2(src, stage / name)
    (stage / 'bin').mkdir()
    for name in ('mynux-perf.exe', 'mynux-bench.exe'):
        shutil.copy2(release / name, stage / 'bin' / name)
    for name in ('mynux.cmd', 'mynux.ps1'):
        shutil.copy2(root / name, stage / name)
    shutil.copytree(root / 'bin' / 'posix', stage / 'bin' / 'posix')
    _copy_app(stage, root, None)
    shutil.copytree(root / 'examples', stage / 'examples')
    shutil.copytree(root / 'tests', stage / 'tests')
    shutil.copytree(root / 'benchmarks' / 'performance', stage / 'benchmarks' / 'performance')
    shutil.copy2(root / 'mynux.toml', stage / 'mynux.toml')
    copy_docs(stage, docs)
    write_quickstart(stage / 'README.txt', version, 'windows')
    verify_staging(stage, 'windows')
    target = output / f'{stage.name}.zip'
    with zipfile.ZipFile(target, 'x', zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        add_tree_zip(zf, stage, stage, stage.name)
    verify_windows_archive(target, version)
    return target


def make_linux(root: Path, mirror: Path, work: Path, docs: Path, version: str,
               output: Path, glibc_target: str) -> Path:
    stage = work / f'Mynux-{version}-Linux'
    stage.mkdir(parents=True)
    # Linux 构建树优先使用 target/release，避免根目录旧副本覆盖新构建；
    # 桌面镜像只携带成品时回退到镜像根目录。
    release = mirror / 'target' / 'release'
    if not (release / 'mynux').is_file():
        release = mirror
    bin_release = release if (release / 'mynux-perf').is_file() else release / 'bin'
    for name in ('mynux', 'mynuxc'):
        src = release / name
        if not src.exists() and name == 'mynuxc':
            src = release / 'mynux'
        shutil.copy2(src, stage / name)
        (stage / name).chmod(0o755)
    for name in ('mynux-perf', 'mynux-bench'):
        src = bin_release / name
        if src.exists():
            (stage / 'bin').mkdir(exist_ok=True)
            shutil.copy2(src, stage / 'bin' / name)
            (stage / 'bin' / name).chmod(0o755)
    _copy_app(stage, root, mirror)
    shutil.copytree(root / 'installer' / 'linux', stage / 'installer' / 'linux')
    shutil.copytree(root / 'installer' / 'audit', stage / 'installer' / 'audit')
    for script in (stage / 'installer').rglob('*.sh'):
        script.chmod(0o755)
    shutil.copytree(root / 'examples', stage / 'examples')
    shutil.copytree(root / 'tests', stage / 'tests')
    shutil.copytree(root / 'benchmarks' / 'performance', stage / 'benchmarks' / 'performance')
    shutil.copy2(root / 'mynux.toml', stage / 'mynux.toml')
    copy_docs(stage, docs)
    write_quickstart(stage / 'README.txt', version, 'linux')
    verify_staging(stage, 'linux')
    audit = subprocess.run(
        [sys.executable, str(root / 'installer' / 'audit' / 'audit_glibc.py'),
         '--root', str(stage), '--target', glibc_target],
        capture_output=True, text=True, timeout=120)
    audit_output = (audit.stdout or '') + (audit.stderr or '')
    print(audit_output, end='' if audit_output.endswith('\n') else '\n')
    if audit.returncode != 0:
        raise SystemExit(f'Linux GLIBC 符号上限审计失败（目标 {glibc_target}），拒绝出包。')
    target = output / f'{stage.name}.tar.gz'
    def filt(info: tarfile.TarInfo) -> tarfile.TarInfo:
        info.uid = info.gid = 0
        info.uname = info.gname = 'root'
        if info.isfile() and (info.name.endswith(('/mynux', '/mynuxc', '/mynux-perf', '/mynux-bench',
                                               '/install.sh', '/uninstall.sh', '/install_common.sh',
                                               '/verify_ubuntu2204.sh'))):
            info.mode = 0o755
        return info
    with tarfile.open(target, 'x:gz') as tf:
        tf.add(stage, arcname=stage.name, filter=filt)
    verify_linux_archive(target, version)
    return target


def make_source(root: Path, docs: Path, version: str, output: Path) -> Path:
    name = f'Mynux-{version}-Source'
    target = output / f'{name}.zip'
    with zipfile.ZipFile(target, 'x', zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        add_tree_zip(zf, root, root, name, source_only=True)
    return target


# ---- 归档自检（重新打开压缩包复核） ------------------------------------------

def verify_windows_archive(archive: Path, version: str) -> None:
    prefix = f'Mynux-{version}-Windows/'
    problems: list[str] = []
    with zipfile.ZipFile(archive) as zf:
        if zf.testzip() is not None:
            problems.append('zip CRC 校验失败')
        names = set(zf.namelist())
        for rel in WINDOWS_FILES + WINDOWS_OPTIONAL_FILES:
            if prefix + rel not in names:
                problems.append(f'[zip] 缺少条目：{rel}')
        for rel in ('app/main.mynux', 'app/utils.mynux'):
            if prefix + rel not in names:
                problems.append(f'[zip] app/ 未入包：{rel}')
    if problems:
        raise SystemExit('Windows 归档自检失败：\n  - ' + '\n  - '.join(problems))


def verify_linux_archive(archive: Path, version: str) -> None:
    prefix = f'Mynux-{version}-Linux/'
    problems: list[str] = []
    with tarfile.open(archive, 'r:gz') as tf:
        members = {m.name: m for m in tf.getmembers()}
        for rel in LINUX_FILES + LINUX_OPTIONAL_FILES:
            member = members.get(prefix + rel)
            if member is None:
                problems.append(f'[tar] 缺少条目：{rel}')
            elif rel in LINUX_EXEC and member.isfile() and not (member.mode & 0o111):
                problems.append(f'[tar] 缺少可执行位：{rel}')
        for rel in ('app/main.mynux', 'app/utils.mynux'):
            if prefix + rel not in members:
                problems.append(f'[tar] app/ 未入包：{rel}')
    if problems:
        raise SystemExit('Linux 归档自检失败：\n  - ' + '\n  - '.join(problems))


# ---- 可选：在 staging 内跑测试门禁 -------------------------------------------

def run_test_gate(stage: Path, platform: str, expected: int | None,
                  env: dict[str, str]) -> dict:
    """在 staging 目录执行 `mynux test` 并套用门禁。返回汇总与输出。"""
    if platform == 'windows':
        cmd = [str(stage / 'mynux.cmd'), 'test']
        run_env = dict(env)
        run_env['PATH'] = f'{stage / "bin" / "posix"};{stage};{run_env.get("PATH", "")}'
    else:
        cmd = ['./mynux', 'test']
        run_env = dict(env)
    proc = subprocess.run(cmd, cwd=stage, env=run_env,
                          capture_output=True, text=True, timeout=600)
    output = (proc.stdout or '') + '\n' + (proc.stderr or '')
    summary = parse_test_summary(output)
    problems = gate_test_run(proc.returncode, summary, expected)
    return {'rc': proc.returncode, 'summary': summary,
            'problems': problems, 'output': output}


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument('--version', required=True)
    parser.add_argument('--replace', action='store_true',
                        help='重建同名版本；先在新目录完成三个包，再替换旧包与SHA清单')
    parser.add_argument('--run-tests', action='store_true',
                        help='staging 完成后在 staging 目录执行 mynux test 并套用门禁')
    parser.add_argument('--expected-tests', type=int, default=None,
                        metavar='N',
                        help='期望通过用例数；传入后 passed 必须等于 N。不传则只要求 passed>0')
    parser.add_argument('--glibc-target', default='2.35', metavar='X.Y',
                        help='Linux 发布允许的最高 GLIBC 符号版本，默认 2.35')
    args = parser.parse_args()
    if args.expected_tests is not None and args.expected_tests <= 0:
        raise SystemExit('--expected-tests 必须为正整数')
    root = Path(__file__).resolve().parent
    mirror = root.parent / 'Mynux-Linux'
    output = root.parent
    docs = root / 'docs'
    for name in DOCS:
        if not (docs / name).is_file():
            raise SystemExit(f'缺少冻结主文档：{docs / name}')
    if args.replace:
        work = Path(tempfile.mkdtemp(prefix=f'package-{args.version}-', dir=root / '.work'))
        package_output = Path(tempfile.mkdtemp(prefix=f'release-{args.version}-', dir=root / '.work'))
    else:
        work = root / '.work' / f'package-{args.version}'
        work.mkdir(parents=True, exist_ok=True)
        package_output = work / 'output'
        package_output.mkdir(exist_ok=True)

    # 先在 staging 内完成测试门禁，再压缩成归档。
    stages: list[tuple[Path, str]] = []
    if args.run_tests:
        win_stage = work / f'Mynux-{args.version}-Windows'
        lin_stage = work / f'Mynux-{args.version}-Linux'
        # 复用 make_* 之前需要相同的 staging；这里仅在显式 --run-tests 时构造，
        # 与 make_* 内的 staging 路径保持一致。
        stages = [(win_stage, 'windows'), (lin_stage, 'linux')]

    artifacts = [
        make_windows(root, work, docs, args.version, package_output),
        make_linux(root, mirror, work, docs, args.version, package_output,
                   args.glibc_target),
        make_source(root, docs, args.version, package_output),
    ]

    if args.run_tests:
        env = os.environ.copy()
        current = 'windows' if os.name == 'nt' else 'linux'
        for stage, platform in stages:
            if platform != current:
                print(f'[test-gate] 跳过 {platform} staging：本机为 {current}，'
                      f'该平台测试门禁需在对应构建主机执行')
                continue
            if not stage.is_dir():
                raise SystemExit(f'测试门禁跳过：staging 不存在 {stage}')
            result = run_test_gate(stage, platform, args.expected_tests, env)
            print(f'[test-gate] {platform}: rc={result["rc"]} '
                  f'summary={result["summary"]}')
            if result['problems']:
                raise SystemExit('测试门禁失败：\n  - ' + '\n  - '.join(result['problems']))

    published = []
    for artifact in artifacts:
        final = output / artifact.name
        if final.exists() and not args.replace:
            raise SystemExit(f'发布包已存在，未覆盖：{final}')
        os.replace(artifact, final)
        published.append(final)
    lines = []
    for path in published:
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        lines.append(f'{digest}  {path.name}')
        print(f'{path}\t{digest}')
    checksum = output / f'Mynux-{args.version}-SHA256.txt'
    checksum_tmp = package_output / checksum.name
    checksum_tmp.write_text('\n'.join(lines) + '\n', encoding='utf-8')
    if checksum.exists() and not args.replace:
        raise SystemExit(f'校验清单已存在，未覆盖：{checksum}')
    os.replace(checksum_tmp, checksum)
    print(checksum)


if __name__ == '__main__':
    main()
