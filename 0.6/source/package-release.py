"""Package a frozen Mynux release without overwriting older releases.

Run after the final Windows/Linux builds and the three reviewed Word documents exist:
    python package-release.py --version 0.6.0   # 正式件须审批标记

发布门禁：
  * 发布审批：0.6 仅在 P0 六项与全量评审 PASS 后，由发布负责人写入审批标记
    （.work/release-0.6/approved.json），并显式传入 --release-approved 方可出包。
  * staging 自检：Windows / Linux 两套 staging 都必须包含 app/（尤其 app/utils.mynux）、
    0.6 新增测试/示例子目录；关键文件存在、非空、二进制魔数正确；Linux 可执行位置位。
  * 归档自检：重新打开生成的 zip / tar.gz，复核关键条目、新增测试/示例目录与
    Linux 可执行位；Source 包复核 workspace 全部 crate 源码已入包。
  * 测试门禁（可选 --run-tests）：解析 `测试汇总：通过 N，失败 F，跳过 S` 汇总行，
    要求 passed > 0、failed == 0、skipped == 0、退出码 0；--expected-tests N 校验
    精确通过数，--min-tests N 校验基线下限；未传时只要求 passed > 0。
"""
from __future__ import annotations

import argparse
import hashlib
import json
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
)
# 内部诊断 / 整改记录，永不随发布包分发；即便误放在 docs/ 也显式排除。
EXCLUDED_DOCS = ('Mynux语言问题诊断核验与整改建议.docx',)
SKIP_DIRS = {'.git', '.work', 'target', '__pycache__', '文档归档'}

# ---- staging / archive 关键条目（相对 staging 根目录） ------------------------

# 次要命令入口（workspace 内除主入口 mynux / mynuxc 别名外的所有 [[bin]]）。
# 封版前若新增 [[bin]]，在此补充；TestWorkspaceBins 会对照 Cargo.toml 自检。
EXTRA_BIN_STEMS = (
    'mynux-bench',
    'mynux-perf',
    'mynux-rt-wave3',
    'mynux-vm-wave3',
    'mynux-native-run',
    'mynux-aot',
    'mynux-lsp',
    'mynux-dbg',
    'mynux-prof',
)

# CLI 子命令 -> 透明转发的兄弟二进制（见 crates/mynuxc/src/main.rs cmd_forward）。
# 这些二进制必须随包入 bin/，否则安装后 `mynux lsp/debug/prof` 找不到兄弟进程。
FORWARD_TOOL_BINS = {'lsp': 'mynux-lsp', 'debug': 'mynux-dbg', 'prof': 'mynux-prof'}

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
WINDOWS_OPTIONAL_FILES = tuple(f'bin/{stem}.exe' for stem in EXTRA_BIN_STEMS)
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
LINUX_OPTIONAL_FILES = tuple(f'bin/{stem}' for stem in EXTRA_BIN_STEMS)
LINUX_EXEC = ('mynux', 'mynuxc',
              *(f'bin/{stem}' for stem in EXTRA_BIN_STEMS),
              'installer/linux/install.sh', 'installer/linux/uninstall.sh',
              'installer/linux/install_common.sh',
              'installer/audit/verify_ubuntu2204.sh')
# tar 打包时强制置可执行位的条目基名（相对路径末段）；与 LINUX_EXEC 对齐，
# 避免在 Windows 打包时 POSIX 权限丢失导致次要入口缺可执行位。
LINUX_EXEC_BASENAMES = frozenset(
    {'mynux', 'mynuxc', 'install.sh', 'uninstall.sh',
     'install_common.sh', 'verify_ubuntu2204.sh', 'build-glibc235.sh'}
    | set(EXTRA_BIN_STEMS)
)

# 0.6 必须随包携带的测试/示例子目录；任一缺失说明 staging 树被裁剪，拒绝出包。
# runtime 与 tools 用例位于 crates/*/tests/（随 workspace crate 源码入 Source 包），
# 不在根 tests/ 下；此处只校验真实存在的根测试目录，避免门禁要求不存在的目录。
EXPECTED_TEST_SUBDIRS = (
    'golden', 'vm', 'native', 'regression',
    'adversarial', 'package', 'crawl',
)
EXPECTED_EXAMPLE_SUBDIRS = ('crawl', 'package')

# 0.6 暂定最低回归基线；最终值应按封版通过数核定并上调。
MIN_TESTS_FLOOR = 211

# 发布审批标记（相对工程根）：仅在 P0 六项与全量评审 PASS 后由发布负责人生成。
APPROVAL_MARKER_REL = Path('.work') / 'release-0.6' / 'approved.json'

# 二进制魔数：Windows PE = MZ；Linux ELF = \x7fELF。
PE_MAGIC = b'MZ'
ELF_MAGIC = b'\x7fELF'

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
                  expected: int | None = None,
                  min_passed: int | None = None) -> list[str]:
    """返回门禁问题列表；空列表表示通过。

    硬性要求：退出码 0、passed > 0、failed == 0、skipped == 0。
    expected 非 None 时，passed 还必须等于 expected（调用者传入期望用例数）。
    min_passed 非 None 时，passed 不得低于该下限；未传入时使用默认回归地板
    MIN_TESTS_FLOOR（当前 211），封版时应按最终通过数更新。
    """
    floor = min_passed if min_passed is not None else MIN_TESTS_FLOOR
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
    if summary['passed'] < floor:
        problems.append(
            f"通过数 {summary['passed']} 低于基线下限 {floor}")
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


def _require_magic(stage: Path, entries: tuple[str, ...], magic: bytes,
                   platform: str, problems: list[str]) -> None:
    """校验二进制魔数，拦截空桩/错架构制品（存在性由 _require_files 负责）。"""
    for rel in entries:
        entry = stage / rel
        if not entry.is_file():
            continue
        if entry.read_bytes()[:len(magic)] != magic:
            problems.append(f'[{platform}] 二进制魔数不符：{rel}')


def verify_staging(stage: Path, platform: str) -> None:
    """检查 staging 关键文件、目录、魔数与 Linux 可执行位；任一问题即退出。"""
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
        _require_magic(stage, ('mynux.exe', 'mynuxc.exe'), PE_MAGIC,
                       platform, problems)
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
        _require_magic(stage, ('mynux', 'mynuxc'), ELF_MAGIC,
                       platform, problems)
    else:
        raise ValueError(f'未知平台：{platform}')
    # 0.6 新增测试/示例子目录必须随包；缺失即视为 staging 被裁剪.
    for rel in EXPECTED_TEST_SUBDIRS:
        if not (stage / 'tests' / rel).is_dir():
            problems.append(f'[{platform}] 缺少测试目录：tests/{rel}')
    for rel in EXPECTED_EXAMPLE_SUBDIRS:
        if not (stage / 'examples' / rel).is_dir():
            problems.append(f'[{platform}] 缺少示例目录：examples/{rel}')
    if problems:
        raise SystemExit('staging 自检失败：\n  - ' + '\n  - '.join(problems))


# ---- 打包辅助 ----------------------------------------------------------------

# 宿主 Python 缓存不应进入任何发布 staging（Linux tar 按目录打包，不能只靠
# 归档时的 SKIP_DIRS；必须先排除再 copytree）。
PYCACHE_IGNORE = shutil.ignore_patterns('__pycache__', '*.pyc', '.pytest_cache')


def copy_tree_clean(src: Path, dst: Path) -> None:
    shutil.copytree(src, dst, ignore=PYCACHE_IGNORE)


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
        if path.suffix.lower() == '.docx' and (
                path.name not in DOCS or path.name in EXCLUDED_DOCS):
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
        text = f'''Mynux {version} Windows\n\n图形安装：运行随版本发布的 Mynux-Setup-{version}.exe；建议勾选 PATH、examples、tests、docs。\n\n压缩包免安装运行时必须完整保留本目录，尤其 bin\\posix。\n\n.\\mynux.cmd --version\n.\\mynux.cmd run examples\\hello.mynux\n.\\mynux.cmd vm examples\\vm_fib.mynux\n.\\mynux.cmd native examples\\vm_fib.mynux\n.\\mynux.cmd test\n\nnative 只加速可证明的纯计算子集；Unsupported 自动回退完整 tree。\n三份主文档位于 docs\\。\n'''
    else:
        text = f'''Mynux {version} Linux\n\n免安装运行：\n./mynux --version\n./mynux run examples/hello.mynux\n./mynux vm examples/vm_fib.mynux\n./mynux vm --max-steps 20000000 examples/vm_fib.mynux\n./mynux native --explain examples/vm_fib.mynux\n./mynux test\n\n引导安装（默认仅当前用户，写入 ~/.local）：\n./installer/linux/install.sh --release ../Mynux-{version}-Linux.tar.gz --update-path\n卸载：\n~/.local/share/mynux/installer/linux/uninstall.sh --yes\n\nnative 只加速可证明的纯计算子集；Unsupported 自动回退完整 tree。\n三份主文档位于 docs/。\n'''
    path.write_text(text, encoding='utf-8')


def binary_has_version(content: bytes, version: str) -> bool:
    """Check this executable's own embedded `mynux X.Y.Z` release banner."""
    return bool(re.search(
        rb'mynux[ \t]+' + re.escape(version.encode('ascii')) + rb'(?![0-9.])',
        content))


def ensure_binary_version(binary: Path, version: str,
                          arguments: tuple[str, ...] = ()) -> None:
    """拒绝把旧构建产物标记为当前发布版本。"""
    if not binary.is_file():
        raise SystemExit(f'发布二进制缺失：{binary}')
    try:
        proc = subprocess.run([str(binary), *arguments], capture_output=True,
                              text=True, encoding='utf-8', errors='replace',
                              timeout=10)
    except subprocess.TimeoutExpired as exc:
        raise SystemExit(f'发布二进制版本检查超时：{binary}（{exc.timeout} 秒）') from exc
    except OSError:
        proc = None
    output = ''
    if proc is not None:
        output = (proc.stdout or '') + (proc.stderr or '')
        if proc.returncode == 0 and re.search(
                rf'(?m)^mynux\s+{re.escape(version)}\b', output):
            return
    # Cross-host packages cannot execute the target binary, so require the same
    # complete release banner to be embedded in that binary itself. A sibling's
    # version or existence never proves this file's provenance.
    content = binary.read_bytes()
    if not content.startswith((ELF_MAGIC, PE_MAGIC)) or not binary_has_version(
            content, version):
        raise SystemExit(
            f'发布二进制未能证明版本为 {version}：{binary}；'
            f'运行输出：{output.strip()}')


def linux_release_dir(mirror: Path, target_dir: str | None = None) -> Path:
    """Resolve the Linux build output, including an explicit Cargo target path."""
    if target_dir:
        release = Path(target_dir)
        if not release.is_absolute():
            release = mirror / release
        if not (release / 'mynux').is_file():
            raise SystemExit(f'Linux target release 缺少 mynux：{release}')
        return release
    release = mirror / 'target' / 'release'
    return release if (release / 'mynux').is_file() else mirror


def _copy_app(stage: Path, canonical: Path, mirror: Path | None,
              release: Path | None = None) -> None:
    """把 app/ 纳入 staging；优先镜像副本，缺失时回退规范根目录。"""
    src = canonical / 'app'
    for candidate in (release / 'app' if release else None,
                      mirror / 'app' if mirror else None):
        if candidate is not None and candidate.is_dir():
            src = candidate
            break
    copy_tree_clean(src, stage / 'app')


# ---- 各平台 staging -----------------------------------------------------------

def cargo_release_dir(root: Path) -> Path:
    """返回本次 workspace 构建使用的 release 目录。"""
    configured = os.environ.get('CARGO_TARGET_DIR')
    if configured:
        target = Path(configured)
        if not target.is_absolute():
            target = root / target
        return target / 'release'
    return root / 'target' / 'release'


def make_windows(root: Path, work: Path, docs: Path, version: str,
                 output: Path, replace: bool = False) -> Path:
    stage = work / f'Mynux-{version}-Windows'
    if stage.exists() and any(stage.iterdir()):
        if not replace:
            raise SystemExit(f'Windows staging 已存在，未覆盖：{stage}')
        shutil.rmtree(stage)
    stage.mkdir(parents=True, exist_ok=True)
    release = cargo_release_dir(root)
    main_binary = release / 'mynux.exe'
    ensure_binary_version(main_binary, version, ('--version',))
    for name in ('mynux.exe', 'mynuxc.exe'):
        src = release / name
        if not src.exists() and name == 'mynuxc.exe':
            src = main_binary
        shutil.copy2(src, stage / name)
    (stage / 'bin').mkdir()
    for stem in EXTRA_BIN_STEMS:
        name = f'{stem}.exe'
        src = release / name
        if src.exists():
            ensure_binary_version(src, version, ('--version',))
            shutil.copy2(src, stage / 'bin' / name)
        else:
            raise SystemExit(f'Windows 构建缺少次要入口：{src}')
    for name in ('mynux.cmd', 'mynux.ps1'):
        shutil.copy2(root / name, stage / name)
    copy_tree_clean(root / 'bin' / 'posix', stage / 'bin' / 'posix')
    _copy_app(stage, root, None)
    copy_tree_clean(root / 'examples', stage / 'examples')
    copy_tree_clean(root / 'tests', stage / 'tests')
    copy_tree_clean(root / 'benchmarks' / 'performance', stage / 'benchmarks' / 'performance')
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
               output: Path, glibc_target: str, replace: bool = False,
               target_dir: str | None = None) -> Path:
    stage = work / f'Mynux-{version}-Linux'
    if stage.exists() and any(stage.iterdir()):
        if not replace:
            raise SystemExit(f'Linux staging 已存在，未覆盖：{stage}')
        shutil.rmtree(stage)
    stage.mkdir(parents=True, exist_ok=True)
    # Linux 构建树优先使用 target/release，避免根目录旧副本覆盖新构建；
    # 桌面镜像只携带成品时回退到镜像根目录。
    release = linux_release_dir(mirror, target_dir)
    binary = release / 'mynux'
    ensure_binary_version(binary, version, ('--version',))
    bin_release = release if (release / 'mynux-perf').is_file() else release / 'bin'
    for stem in EXTRA_BIN_STEMS:
        ensure_binary_version(bin_release / stem, version, ('--version',))
    for name in ('mynux', 'mynuxc'):
        src = release / name
        if not src.exists() and name == 'mynuxc':
            src = release / 'mynux'
        shutil.copy2(src, stage / name)
        (stage / name).chmod(0o755)
    for stem in EXTRA_BIN_STEMS:
        src = bin_release / stem
        if src.is_file():
            ensure_binary_version(src, version, ('--version',))
            (stage / 'bin').mkdir(exist_ok=True)
            shutil.copy2(src, stage / 'bin' / stem)
            (stage / 'bin' / stem).chmod(0o755)
        else:
            raise SystemExit(f'Linux 构建缺少次要入口：{src}')
    _copy_app(stage, root, mirror, release)
    copy_tree_clean(root / 'installer' / 'linux', stage / 'installer' / 'linux')
    copy_tree_clean(root / 'installer' / 'audit', stage / 'installer' / 'audit')
    for script in (stage / 'installer').rglob('*.sh'):
        script.chmod(0o755)
    copy_tree_clean(root / 'examples', stage / 'examples')
    copy_tree_clean(root / 'tests', stage / 'tests')
    copy_tree_clean(root / 'benchmarks' / 'performance', stage / 'benchmarks' / 'performance')
    shutil.copy2(root / 'mynux.toml', stage / 'mynux.toml')
    copy_docs(stage, docs)
    write_quickstart(stage / 'README.txt', version, 'linux')
    verify_staging(stage, 'linux')
    audit = subprocess.run(
        [sys.executable, str(root / 'installer' / 'audit' / 'audit_glibc.py'),
         '--root', str(stage), '--target', glibc_target],
        capture_output=True, text=True, encoding='utf-8', errors='replace',
        timeout=120)
    audit_output = (audit.stdout or '') + (audit.stderr or '')
    print(audit_output, end='' if audit_output.endswith('\n') else '\n')
    if audit.returncode != 0:
        raise SystemExit(f'Linux GLIBC 符号上限审计失败（目标 {glibc_target}），拒绝出包。')
    target = output / f'{stage.name}.tar.gz'
    def filt(info: tarfile.TarInfo) -> tarfile.TarInfo:
        info.uid = info.gid = 0
        info.uname = info.gname = 'root'
        base = info.name.rsplit('/', 1)[-1]
        if info.isfile() and base in LINUX_EXEC_BASENAMES:
            info.mode = 0o755
        return info
    with tarfile.open(target, 'x:gz') as tf:
        tf.add(stage, arcname=stage.name, filter=filt)
    verify_linux_archive(target, version)
    return target


def make_source(root: Path, docs: Path, version: str, output: Path) -> Path:
    name = f'Mynux-{version}-Source'
    target = output / f'{name}.zip'
    # 正式仓库必须从 Git commit 的跟踪树打包（git archive），不能用 rglob
    # 扫工作树：否则 ignored 的 .rmeta/测试输出会混入，且 Windows 工作树
    # 的 CRLF 会与 LF blob 漂移。合成单测根目录没有 Git，仍用 rglob 兜底。
    probe = subprocess.run(
        ['git', '-C', str(root), 'rev-parse', '--is-inside-work-tree'],
        capture_output=True, text=True, encoding='utf-8', errors='replace')
    if probe.returncode == 0 and probe.stdout.strip() == 'true':
        (root / '.work').mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='source-archive-', dir=root / '.work') as td:
            raw = Path(td) / 'git-archive.zip'
            archived = subprocess.run(
                ['git', '-C', str(root), 'archive', '--format=zip',
                 '--output', str(raw), 'HEAD'],
                capture_output=True, text=True, encoding='utf-8', errors='replace')
            if archived.returncode != 0:
                raise SystemExit(
                    f'git archive 失败，拒绝生成 Source 包：{archived.stderr.strip()}')
            with zipfile.ZipFile(raw) as src, zipfile.ZipFile(
                    target, 'x', zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
                for info in src.infolist():
                    if info.is_dir():
                        continue
                    rel = Path(info.filename)
                    if any(part in SKIP_DIRS for part in rel.parts):
                        continue
                    if rel.suffix.lower() == '.docx' and (
                            rel.name not in DOCS or rel.name in EXCLUDED_DOCS):
                        continue
                    if rel.name in {'mynux.exe', 'mynuxc.exe'} or (
                            rel.parts[:1] == ('bin',) and rel.suffix.lower() == '.exe'):
                        continue
                    entry = zipfile.ZipInfo(f'{name}/{rel.as_posix()}',
                                            date_time=info.date_time)
                    entry.compress_type = zipfile.ZIP_DEFLATED
                    entry.external_attr = info.external_attr
                    zf.writestr(entry, src.read(info))
    else:
        with zipfile.ZipFile(target, 'x', zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
            add_tree_zip(zf, root, root, name, source_only=True)
    verify_source_archive(target, root, version)
    return target


# ---- 归档自检（重新打开压缩包复核） ------------------------------------------

def verify_windows_archive(archive: Path, version: str) -> None:
    prefix = f'Mynux-{version}-Windows/'
    problems: list[str] = []
    with zipfile.ZipFile(archive) as zf:
        if zf.testzip() is not None:
            problems.append('zip CRC 校验失败')
        names = set(zf.namelist())
        for name in sorted(names):
            parts = Path(name).parts
            if any(part in {'__pycache__', '.work', 'target', '.git'} for part in parts)                     or name.endswith(('.pyc', '.pyo', '.rmeta')):
                problems.append(f'[zip] 含构建/缓存残留：{name}')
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
        for name in sorted(members):
            parts = Path(name).parts
            if any(part in {'__pycache__', '.work', 'target', '.git'} for part in parts)                     or name.endswith(('.pyc', '.pyo', '.rmeta')):
                problems.append(f'[tar] 含构建/缓存残留：{name}')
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


def parse_workspace_members(root: Path) -> list[str]:
    """从根 Cargo.toml 解析 [workspace] members 列表（相对路径）。"""
    cargo = root / 'Cargo.toml'
    text = cargo.read_text(encoding='utf-8')
    block = re.search(r'members\s*=\s*\[(.*?)\]', text, re.S)
    if not block:
        return []
    return re.findall(r'"([^"]+)"', block.group(1))


def workspace_version(root: Path) -> str:
    """读取根 Cargo.toml 的 [workspace.package] version。"""
    text = (root / 'Cargo.toml').read_text(encoding='utf-8')
    block = re.search(r'(?ms)^\[workspace\.package\]\s*(.*?)(?=^\[|\Z)', text)
    if not block:
        raise SystemExit('Cargo.toml 缺少 [workspace.package]')
    match = re.search(r'^version\s*=\s*["\']([^"\']+)["\']\s*$',
                      block.group(1), re.M)
    if not match:
        raise SystemExit('Cargo.toml 的 [workspace.package] 缺少 version')
    return match.group(1)


def verify_source_archive(archive: Path, root: Path, version: str) -> None:
    """复核 Source 包：workspace 全部 crate、新增测试/示例目录均已入包。"""
    prefix = f'Mynux-{version}-Source/'
    problems: list[str] = []
    with zipfile.ZipFile(archive) as zf:
        names = set(zf.namelist())
    for name in sorted(names):
        rel = name[len(prefix):] if name.startswith(prefix) else name
        parts = Path(rel).parts
        if (any(part in SKIP_DIRS for part in parts)
                or rel.endswith(('.pyc', '.pyo', '.rmeta'))
                or '__pycache__' in parts):
            problems.append(f'[source] 含构建/缓存残留：{rel}')
    # 正式仓库的 Source 包必须是 HEAD 跟踪树（可少掉有意排除的二进制），
    # 任何 ignored/untracked 文件混入都说明打包来源不再是干净 commit。
    probe = subprocess.run(
        ['git', '-C', str(root), 'rev-parse', '--is-inside-work-tree'],
        capture_output=True, text=True, encoding='utf-8', errors='replace')
    if probe.returncode == 0 and probe.stdout.strip() == 'true':
        tracked_proc = subprocess.run(
            ['git', '-C', str(root), '-c', 'core.quotePath=false',
             'ls-tree', '-r', '--name-only', 'HEAD'],
            capture_output=True, text=True, encoding='utf-8', errors='replace')
        if tracked_proc.returncode == 0:
            tracked = {entry for entry in tracked_proc.stdout.splitlines() if entry}
            for name in sorted(names):
                if name.endswith('/'):
                    continue
                rel = name[len(prefix):] if name.startswith(prefix) else name
                if rel not in tracked:
                    problems.append(f'[source] 条目不在 HEAD 跟踪树中：{rel}')
    for member in parse_workspace_members(root):
        if f'{prefix}{member}/Cargo.toml' not in names:
            problems.append(f'[source] 工作区 crate 未入包：{member}')
        if not any(n.startswith(f'{prefix}{member}/src/') for n in names):
            problems.append(f'[source] crate 源码缺失：{member}')
    for rel in EXPECTED_TEST_SUBDIRS:
        if not any(n.startswith(f'{prefix}tests/{rel}/') for n in names):
            problems.append(f'[source] 测试目录未入包：tests/{rel}')
    for rel in EXPECTED_EXAMPLE_SUBDIRS:
        if not any(n.startswith(f'{prefix}examples/{rel}/') for n in names):
            problems.append(f'[source] 示例目录未入包：examples/{rel}')
    if problems:
        raise SystemExit('Source 归档自检失败：\n  - ' + '\n  - '.join(problems))


def release_approval_problems(version: str, approved: bool,
                              marker: Path, source_commit: str | None,
                              worktree_clean: bool) -> list[str]:
    """0.6 出包审批门禁；返回问题列表，空列表表示通过。

    审批必须绑定干净工作树上的精确 Git commit，避免旧 marker 被新源码复用。
    P0 六项与全量评审未 PASS 前不得生成审批标记。
    """
    problems: list[str] = []
    if not approved:
        problems.append(
            '未提供 --release-approved：0.6 仅在 P0 六项与全量评审 PASS 后，'
            '由发布负责人写入审批标记方可出包。')
        return problems
    if not marker.is_file():
        problems.append(f'审批标记缺失：{marker}（评审 PASS 后由发布负责人生成）')
        return problems
    try:
        data = json.loads(marker.read_text(encoding='utf-8'))
    except (json.JSONDecodeError, OSError, UnicodeError) as exc:
        problems.append(f'审批标记无法读取或解析：{exc}')
        return problems
    if not isinstance(data, dict):
        problems.append('审批标记顶层必须是 JSON 对象')
        return problems
    if data.get('status') != 'approved':
        problems.append('审批标记 status 非 approved')
    if data.get('release_version') != version:
        problems.append(
            f"审批标记版本 {data.get('release_version')} 与本次 {version} 不一致")
    if not source_commit:
        problems.append('无法确定当前 Git commit，拒绝出包')
    elif data.get('source_commit') != source_commit:
        problems.append(
            f"审批标记 commit {data.get('source_commit')} 与当前 {source_commit} 不一致")
    if not worktree_clean:
        problems.append('Git 工作树不干净；必须先提交源码，再对该 commit 复核并批准')
    return problems


# ---- 可选：在 staging 内跑测试门禁 -------------------------------------------

def run_test_gate(stage: Path, platform: str, expected: int | None,
                  min_passed: int | None,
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
                          capture_output=True, text=True, encoding='utf-8',
                          errors='replace', timeout=600)
    output = (proc.stdout or '') + '\n' + (proc.stderr or '')
    summary = parse_test_summary(output)
    problems = gate_test_run(proc.returncode, summary, expected, min_passed)
    return {'rc': proc.returncode, 'summary': summary,
            'problems': problems, 'output': output}


def main() -> None:
    # 中文 Windows 控制台默认 GBK，print 审计/中文输出会 UnicodeEncodeError。
    if sys.stdout.encoding and sys.stdout.encoding.lower() not in ('utf-8', 'utf8'):
        sys.stdout.reconfigure(encoding='utf-8', errors='replace')
        sys.stderr.reconfigure(encoding='utf-8', errors='replace')
    parser = argparse.ArgumentParser()
    parser.add_argument('--version', required=True,
                        help='发布版本，必须与 Cargo.toml [workspace.package].version 一致')
    parser.add_argument('--replace', action='store_true',
                        help='重建同名版本；先在新目录完成三个包，再替换旧包与SHA清单')
    parser.add_argument('--run-tests', action='store_true',
                        help='staging 完成后在 staging 目录执行 mynux test 并套用门禁')
    parser.add_argument('--expected-tests', type=int, default=None,
                        metavar='N',
                        help='期望通过用例数；传入后 passed 必须等于 N。不传则只要求 passed>0')
    parser.add_argument('--min-tests', type=int, default=None, metavar='N',
                        help=f'通过用例数下限（基线回归地板）；不传时默认 {MIN_TESTS_FLOOR}')
    parser.add_argument('--release-approved', action='store_true',
                        help='发布审批标记；0.6 仅在 P0/全量评审 PASS 后配合审批标记出包')
    parser.add_argument('--glibc-target', default='2.35', metavar='X.Y',
                        help='Linux 发布允许的最高 GLIBC 符号版本，默认 2.35')
    parser.add_argument('--output-dir', default=None, metavar='DIR',
                        help='发布产物输出目录（默认 D:/engineering/releases/<version>）')
    parser.add_argument('--linux-mirror', default=None, metavar='DIR',
                        help='本次 Linux 构建产物所在目录（须含 target/release/mynux，'
                             '可选 bin/<EXTRA_BIN>）；默认使用相邻 Mynux-Linux')
    parser.add_argument('--linux-target-dir', default=None, metavar='DIR',
                        help='Linux 构建使用的 CARGO_TARGET_DIR；相对路径以 --linux-mirror 为基准')
    args = parser.parse_args()
    if args.expected_tests is not None and args.expected_tests <= 0:
        raise SystemExit('--expected-tests 必须为正整数')
    if args.min_tests is not None and args.min_tests <= 0:
        raise SystemExit('--min-tests 必须为正整数')
    if args.min_tests is not None and args.min_tests < MIN_TESTS_FLOOR:
        raise SystemExit(
            f'--min-tests {args.min_tests} 不得低于回归地板 {MIN_TESTS_FLOOR}')
    min_tests = args.min_tests if args.min_tests is not None else MIN_TESTS_FLOOR
    root = Path(__file__).resolve().parent
    expected_version = workspace_version(root)
    if args.version != expected_version:
        raise SystemExit(
            f'发布版本 {args.version} 与 Cargo workspace 版本 {expected_version} 不一致')
    output = (Path(args.output_dir).resolve() if args.output_dir
              else Path(r'D:\engineering\releases') / args.version)
    output.mkdir(parents=True, exist_ok=True)
    docs = root / 'docs'
    approval_marker = root / APPROVAL_MARKER_REL
    try:
        source_commit = subprocess.run(
            ['git', 'rev-parse', 'HEAD'], cwd=root, check=True,
            capture_output=True, text=True, encoding='utf-8',
            errors='replace').stdout.strip()
        status = subprocess.run(
            ['git', 'status', '--porcelain'], cwd=root, check=True,
            capture_output=True, text=True, encoding='utf-8',
            errors='replace').stdout
        worktree_clean = not status.strip()
    except (OSError, subprocess.CalledProcessError) as exc:
        source_commit = None
        worktree_clean = False
        print(f'无法核对 Git 发布状态：{exc}', file=sys.stderr)
    approval = release_approval_problems(
        args.version, args.release_approved, approval_marker,
        source_commit, worktree_clean)
    if approval:
        raise SystemExit('发布审批未通过：\n  - ' + '\n  - '.join(approval))
    mirror = Path(args.linux_mirror).resolve() if args.linux_mirror else Path(r'D:\engineering\Mynux-Linux-mirror')
    linux_release = linux_release_dir(
        mirror, args.linux_target_dir or os.environ.get('CARGO_TARGET_DIR'))
    if not (linux_release / 'mynux').is_file():
        raise SystemExit(f'Linux 构建镜像缺少新鲜 mynux：{linux_release}')
    ensure_binary_version(linux_release / 'mynux', args.version, ('--version',))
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
        make_windows(root, work, docs, args.version, package_output, args.replace),
        make_linux(root, mirror, work, docs, args.version, package_output,
                   args.glibc_target, args.replace, args.linux_target_dir),
        make_source(root, docs, args.version, package_output),
    ]
    # 同步生成 Linux 一键安装引导产物：自解压 .run 与原生 Debian/Ubuntu .deb
    import importlib.util as _ilu
    _spec = _ilu.spec_from_file_location('build_oneclick', root / 'installer' / 'linux' / 'build_oneclick.py')
    _oneclick = _ilu.module_from_spec(_spec)
    _spec.loader.exec_module(_oneclick)
    _linux_tar = artifacts[1]
    artifacts.append(_oneclick.build_run(_linux_tar, args.version, package_output))
    artifacts.append(_oneclick.build_deb(_linux_tar, args.version, package_output))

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
            result = run_test_gate(stage, platform, args.expected_tests,
                                   min_tests, env)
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
