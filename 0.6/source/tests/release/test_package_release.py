# -*- coding: utf-8 -*-
"""发布链脚本单测（G 领域，不打包、不触发真实出包）。

运行：
    python -m unittest discover -s tests/release -v

覆盖：
  * 测试汇总解析与门禁（含 --expected-tests / --min-tests 口径）；
  * Source 包 workspace crate / 新增测试·示例目录覆盖复核；
  * staging 新增 0.6 子目录与二进制魔数门禁；
  * 0.6 出包审批标记门禁；
  * Source 包排除 .work / target 等构建目录。
"""
from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    'package_release', REPO_ROOT / 'package-release.py')
pr = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(pr)


def _write(path: Path, data: bytes = b'x') -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


class TestSummaryParsing(unittest.TestCase):
    def test_parse_valid_summary(self) -> None:
        text = '测试汇总：通过 101，失败 0，跳过 0'
        summary = pr.parse_test_summary(text)
        self.assertEqual(summary, {'passed': 101, 'failed': 0, 'skipped': 0})

    def test_parse_missing_summary(self) -> None:
        self.assertIsNone(pr.parse_test_summary('no summary line here'))


class TestGateTestRun(unittest.TestCase):
    def test_pass_clean_run(self) -> None:
        summary = {'passed': 101, 'failed': 0, 'skipped': 0}
        self.assertEqual(pr.gate_test_run(0, summary, min_passed=101), [])

    def test_nonzero_rc_fails(self) -> None:
        summary = {'passed': 101, 'failed': 0, 'skipped': 0}
        problems = pr.gate_test_run(134, summary)
        self.assertTrue(any('退出码' in p for p in problems))

    def test_failed_or_skipped_fails(self) -> None:
        self.assertTrue(pr.gate_test_run(
            0, {'passed': 10, 'failed': 2, 'skipped': 0}))
        self.assertTrue(pr.gate_test_run(
            0, {'passed': 10, 'failed': 0, 'skipped': 1}))

    def test_expected_exact_match(self) -> None:
        summary = {'passed': 101, 'failed': 0, 'skipped': 0}
        self.assertEqual(pr.gate_test_run(0, summary, expected=101, min_passed=101), [])
        problems = pr.gate_test_run(0, summary, expected=100)
        self.assertTrue(any('期望数' in p for p in problems))

    def test_min_passed_floor(self) -> None:
        low = {'passed': 90, 'failed': 0, 'skipped': 0}
        problems = pr.gate_test_run(0, low, min_passed=101)
        self.assertTrue(any('下限' in p for p in problems))
        # 恰好等于下限不算回归
        at_floor = {'passed': 101, 'failed': 0, 'skipped': 0}
        self.assertEqual(pr.gate_test_run(0, at_floor, min_passed=101), [])

    def test_default_floor_is_211(self) -> None:
        # 0.6 暂定回归地板为 211；封版前按最终通过数核定。
        low = {'passed': 210, 'failed': 0, 'skipped': 0}
        problems = pr.gate_test_run(0, low)
        self.assertTrue(any('211' in p for p in problems))
        baseline = {'passed': 211, 'failed': 0, 'skipped': 0}
        self.assertEqual(pr.gate_test_run(0, baseline), [])

    def test_expected_subdirs_cover_wave2(self) -> None:
        for sub in ('golden', 'vm', 'native', 'regression', 'adversarial',
                    'package', 'crawl'):
            self.assertIn(sub, pr.EXPECTED_TEST_SUBDIRS)
        self.assertEqual(pr.MIN_TESTS_FLOOR, 211)

    def test_summary_missing(self) -> None:
        problems = pr.gate_test_run(0, None)
        self.assertTrue(problems)


class TestWorkspaceMembers(unittest.TestCase):
    def test_parse_real_workspace_members(self) -> None:
        members = pr.parse_workspace_members(REPO_ROOT)
        self.assertIn('crates/mynux-crawl', members)
        self.assertIn('crates/mynux-package', members)
        self.assertIn('crates/mynux-std', members)

    def test_parse_synthetic_members(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / 'Cargo.toml').write_text(
                '[workspace]\nmembers = [\n'
                '    "crates/mynux-demo-a", # 注释\n'
                '    "crates/mynux-demo-b",\n]\n',
                encoding='utf-8')
            members = pr.parse_workspace_members(root)
            self.assertEqual(members, ['crates/mynux-demo-a', 'crates/mynux-demo-b'])


def _workspace_bin_stems() -> set[str]:
    """扫描真实工作区全部 Cargo.toml 的 [[bin]] name。"""
    stems: set[str] = set()
    for toml in (REPO_ROOT / 'crates').rglob('Cargo.toml'):
        text = toml.read_text(encoding='utf-8')
        if '[[bin]]' not in text:
            continue
        for block in text.split('[[bin]]')[1:]:
            match = re.search(r'name\s*=\s*"([^"]+)"', block)
            if match:
                stems.add(match.group(1))
    return stems


class TestWorkspaceBins(unittest.TestCase):
    def test_extra_bins_cover_all_secondary_workspace_bins(self) -> None:
        # 主入口 mynux（mynuxc crate 的 bin 名）走 WINDOWS/LINUX_FILES；
        # 其余 [[bin]] 必须全部进入 EXTRA_BIN_STEMS，否则打包门禁漏收。
        main_entries = {'mynux'}
        secondary = _workspace_bin_stems() - main_entries
        self.assertEqual(secondary, set(pr.EXTRA_BIN_STEMS))

    def test_optional_file_lists_derive_from_stems(self) -> None:
        self.assertEqual(
            pr.WINDOWS_OPTIONAL_FILES,
            tuple(f'bin/{stem}.exe' for stem in pr.EXTRA_BIN_STEMS))
        self.assertEqual(
            pr.LINUX_OPTIONAL_FILES,
            tuple(f'bin/{stem}' for stem in pr.EXTRA_BIN_STEMS))
        for stem in pr.EXTRA_BIN_STEMS:
            self.assertIn(f'bin/{stem}', pr.LINUX_EXEC)


def _make_windows_stage(root: Path) -> Path:
    stage = root / 'stage'
    for rel in pr.WINDOWS_FILES:
        _write(stage / rel, pr.PE_MAGIC)
    for rel in ('bin/posix', 'examples', 'tests', 'docs'):
        (stage / rel).mkdir(parents=True, exist_ok=True)
    _write(stage / 'bin/posix' / 'sh.exe', b'x')
    for rel in pr.WINDOWS_OPTIONAL_FILES:
        _write(stage / rel, pr.PE_MAGIC)
    for sub in pr.EXPECTED_TEST_SUBDIRS:
        (stage / 'tests' / sub).mkdir(parents=True, exist_ok=True)
    for sub in pr.EXPECTED_EXAMPLE_SUBDIRS:
        (stage / 'examples' / sub).mkdir(parents=True, exist_ok=True)
    return stage


def _make_linux_stage(root: Path) -> Path:
    stage = root / 'stage'
    for rel in pr.LINUX_FILES:
        _write(stage / rel, pr.ELF_MAGIC)
    for rel in ('examples', 'tests', 'docs', 'installer/linux', 'installer/audit'):
        (stage / rel).mkdir(parents=True, exist_ok=True)
    for rel in pr.LINUX_OPTIONAL_FILES:
        _write(stage / rel, pr.ELF_MAGIC)
    for sub in pr.EXPECTED_TEST_SUBDIRS:
        (stage / 'tests' / sub).mkdir(parents=True, exist_ok=True)
    for sub in pr.EXPECTED_EXAMPLE_SUBDIRS:
        (stage / 'examples' / sub).mkdir(parents=True, exist_ok=True)
    # Linux 自检在 POSIX 平台核对可执行位；fixture 须预先置位（Windows 跳过该检查）。
    for rel in pr.LINUX_EXEC:
        entry = stage / rel
        if entry.is_file():
            entry.chmod(0o755)
    return stage


class TestVerifyStaging(unittest.TestCase):
    def test_windows_valid_stage_passes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = _make_windows_stage(Path(td))
            pr.verify_staging(stage, 'windows')  # 不抛异常即通过

    def test_linux_valid_stage_passes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = _make_linux_stage(Path(td))
            pr.verify_staging(stage, 'linux')

    def test_missing_new_example_dir_fails(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = _make_windows_stage(Path(td))
            (stage / 'examples' / 'package').rmdir()
            with self.assertRaises(SystemExit) as ctx:
                pr.verify_staging(stage, 'windows')
            self.assertIn('examples/package', str(ctx.exception))

    def test_missing_new_test_dir_fails(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = _make_linux_stage(Path(td))
            (stage / 'tests' / 'crawl').rmdir()
            with self.assertRaises(SystemExit) as ctx:
                pr.verify_staging(stage, 'linux')
            self.assertIn('tests/crawl', str(ctx.exception))

    def test_bad_pe_magic_fails(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = _make_windows_stage(Path(td))
            (stage / 'mynux.exe').write_bytes(b'XXXX')
            with self.assertRaises(SystemExit) as ctx:
                pr.verify_staging(stage, 'windows')
            self.assertIn('魔数', str(ctx.exception))

    def test_bad_elf_magic_fails(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = _make_linux_stage(Path(td))
            (stage / 'mynux').write_bytes(b'XXXX')
            with self.assertRaises(SystemExit) as ctx:
                pr.verify_staging(stage, 'linux')
            self.assertIn('魔数', str(ctx.exception))


def _build_source_zip(root: Path, version: str, out: Path) -> Path:
    name = f'Mynux-{version}-Source'
    target = out / f'{name}.zip'
    with zipfile.ZipFile(target, 'x', zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        pr.add_tree_zip(zf, root, root, name, source_only=True)
    return target


def _make_synthetic_source_root(td: Path) -> Path:
    root = td / 'srcroot'
    root.mkdir(parents=True, exist_ok=True)
    (root / 'Cargo.toml').write_text(
        '[workspace]\nmembers = [\n'
        '    "crates/mynux-demo-a",\n'
        '    "crates/mynux-demo-b",\n]\n',
        encoding='utf-8')
    for member in ('mynux-demo-a', 'mynux-demo-b'):
        crate = root / 'crates' / member
        _write(crate / 'Cargo.toml', b'[package]\nname = "%s"\n' % member.encode())
        _write(crate / 'src' / 'lib.rs', b'// ok')
    for sub in pr.EXPECTED_TEST_SUBDIRS:
        (root / 'tests' / sub).mkdir(parents=True, exist_ok=True)
        _write(root / 'tests' / sub / '.keep')
    for sub in pr.EXPECTED_EXAMPLE_SUBDIRS:
        (root / 'examples' / sub).mkdir(parents=True, exist_ok=True)
        _write(root / 'examples' / sub / '.keep')
    return root


class TestSourceArchive(unittest.TestCase):
    def test_source_archive_covers_all_crates(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            root = _make_synthetic_source_root(td)
            out = td / 'out'
            out.mkdir()
            target = pr.make_source(root, td / 'docs', '0.5.0-test', out)
            # 复核不抛异常即通过
            pr.verify_source_archive(target, root, '0.5.0-test')

    def test_source_archive_detects_missing_crate(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            root = _make_synthetic_source_root(td)
            # 删除其中一个 crate 的源码，仅留 Cargo.toml
            shutil.rmtree(root / 'crates' / 'mynux-demo-b' / 'src')
            out = td / 'out'
            out.mkdir()
            target = _build_source_zip(root, '0.5.0-test', out)
            with self.assertRaises(SystemExit) as ctx:
                pr.verify_source_archive(target, root, '0.5.0-test')
            self.assertIn('mynux-demo-b', str(ctx.exception))

    def test_source_archive_detects_missing_example(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            root = _make_synthetic_source_root(td)
            shutil.rmtree(root / 'examples' / 'crawl')
            out = td / 'out'
            out.mkdir()
            target = _build_source_zip(root, '0.5.0-test', out)
            with self.assertRaises(SystemExit) as ctx:
                pr.verify_source_archive(target, root, '0.5.0-test')
            self.assertIn('examples/crawl', str(ctx.exception))

    def test_source_pack_excludes_build_dirs(self) -> None:
        self.assertIn('target', pr.SKIP_DIRS)
        self.assertIn('.work', pr.SKIP_DIRS)
        self.assertIn('__pycache__', pr.SKIP_DIRS)

    def test_git_source_archive_ignores_untracked_and_cache_files(self) -> None:
        if not shutil.which('git'):
            self.skipTest('git 不可用')
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            root = _make_synthetic_source_root(td)
            git = subprocess.run(['git', 'init'], cwd=root,
                                 capture_output=True, text=True)
            if git.returncode != 0:
                self.skipTest('git init 失败')
            subprocess.run(['git', 'config', 'user.email', 'test@local.invalid'],
                           cwd=root, check=True)
            subprocess.run(['git', 'config', 'user.name', 'Mynux Test'],
                           cwd=root, check=True)
            subprocess.run(['git', 'add', '.'], cwd=root, check=True)
            subprocess.run(['git', 'commit', '-m', 'fixture'],
                           cwd=root, check=True, capture_output=True)
            # 这些文件当前存在于工作树但没有被跟踪；Source 包绝不能收进去。
            _write(root / 'stray.rmeta', b'ignored build cache')
            _write(root / 'tests' / 'release' / '__pycache__' / 'x.pyc', b'cache')
            out = td / 'out'
            out.mkdir()
            target = pr.make_source(root, td / 'docs', '0.5.0-test', out)
            with zipfile.ZipFile(target) as zf:
                names = zf.namelist()
            self.assertFalse(any(n.endswith('.rmeta') for n in names), names)
            self.assertFalse(any('__pycache__' in n or n.endswith('.pyc')
                                 for n in names), names)
            self.assertTrue(any(n.endswith('Cargo.toml') for n in names))

    def test_copy_tree_clean_skips_python_cache(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            src = td / 'src'
            _write(src / 'keep.txt', b'ok')
            _write(src / '__pycache__' / 'x.pyc', b'cache')
            dst = td / 'dst'
            pr.copy_tree_clean(src, dst)
            self.assertTrue((dst / 'keep.txt').is_file())
            self.assertFalse((dst / '__pycache__').exists())


class TestBinaryVersionGate(unittest.TestCase):
    def test_cross_host_accepts_own_embedded_release_banner(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            binary = Path(td) / 'mynux-perf'
            binary.write_bytes(pr.ELF_MAGIC + b'\0mynux 0.6.0\0(tool: mynux-perf)')
            with mock.patch.object(pr.subprocess, 'run', side_effect=OSError('cross-host')):
                pr.ensure_binary_version(binary, '0.6.0', ('--version',))

    def test_cross_host_rejects_bare_version_and_sibling_banner(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            helper = root / 'mynux-perf'
            helper.write_bytes(pr.ELF_MAGIC + b'\0package version 0.6.0\0')
            (root / 'mynux').write_bytes(pr.ELF_MAGIC + b'\0mynux 0.6.0\0')
            with mock.patch.object(pr.subprocess, 'run', side_effect=OSError('cross-host')):
                with self.assertRaises(SystemExit):
                    pr.ensure_binary_version(helper, '0.6.0', ('--version',))


class TestApprovalGate(unittest.TestCase):
    def test_marker_path_is_version_060(self) -> None:
        self.assertEqual(
            pr.APPROVAL_MARKER_REL,
            Path('.work') / 'release-0.6' / 'approved.json')

    def test_refuses_without_flag(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            problems = pr.release_approval_problems(
                '0.6.0', False, marker, 'abc123', True)
            self.assertTrue(problems)
            self.assertIn('--release-approved', problems[0])

    def test_refuses_marker_missing(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            problems = pr.release_approval_problems(
                '0.6.0', True, marker, 'abc123', True)
            self.assertTrue(any('审批标记缺失' in p for p in problems))

    def test_refuses_bad_status(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            marker.write_text(json.dumps(
                {'status': 'pending', 'release_version': '0.6.0'}),
                encoding='utf-8')
            problems = pr.release_approval_problems(
                '0.6.0', True, marker, 'abc123', True)
            self.assertTrue(any('status' in p for p in problems))

    def test_refuses_non_object_marker(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            marker.write_text('[]', encoding='utf-8')
            problems = pr.release_approval_problems(
                '0.6.0', True, marker, 'abc123', True)
            self.assertTrue(any('顶层必须是 JSON 对象' in p for p in problems))

    def test_refuses_invalid_utf8_marker(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            marker.write_bytes(b'\xff\xfe')
            problems = pr.release_approval_problems(
                '0.6.0', True, marker, 'abc123', True)
            self.assertTrue(any('无法读取或解析' in p for p in problems))

    def test_refuses_version_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            marker.write_text(json.dumps(
                {'status': 'approved', 'release_version': '0.4.0'}),
                encoding='utf-8')
            problems = pr.release_approval_problems(
                '0.6.0', True, marker, 'abc123', True)
            self.assertTrue(any('不一致' in p for p in problems))

    def test_passes_with_valid_marker(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            marker.write_text(json.dumps(
                {'status': 'approved', 'release_version': '0.6.0',
                 'source_commit': 'abc123',
                 'reviewer': 'release owner', 'date': '2026-12-27'}),
                encoding='utf-8')
            self.assertEqual(
                pr.release_approval_problems(
                    '0.6.0', True, marker, 'abc123', True), [])

    def test_refuses_commit_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            marker.write_text(json.dumps(
                {'status': 'approved', 'release_version': '0.6.0',
                 'source_commit': 'old123'}), encoding='utf-8')
            problems = pr.release_approval_problems(
                '0.6.0', True, marker, 'new456', True)
            self.assertTrue(any('commit' in problem for problem in problems))

    def test_refuses_dirty_worktree(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            marker = Path(td) / 'approved.json'
            marker.write_text(json.dumps(
                {'status': 'approved', 'release_version': '0.6.0',
                 'source_commit': 'abc123'}), encoding='utf-8')
            problems = pr.release_approval_problems(
                '0.6.0', True, marker, 'abc123', False)
            self.assertTrue(any('工作树不干净' in problem for problem in problems))

    def test_cli_refuses_without_flag(self) -> None:
        # 门禁正反测试：未提供 --release-approved 直接出包必须非零退出并拦截。
        proc = subprocess.run(
            [sys.executable, '-X', 'utf8', str(REPO_ROOT / 'package-release.py'),
             '--version', '0.6.0'],
            cwd=REPO_ROOT, capture_output=True, text=True, encoding='utf-8')
        self.assertNotEqual(proc.returncode, 0)
        combined = (proc.stdout or '') + (proc.stderr or '')
        self.assertIn('--release-approved', combined)
        self.assertIn('审批', combined)


class TestExcludedDocs(unittest.TestCase):
    def test_diagnostic_doc_not_in_release_docs(self) -> None:
        for name in pr.EXCLUDED_DOCS:
            self.assertNotIn(name, pr.DOCS)

    def test_source_archive_excludes_diagnostic_doc(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            root = _make_synthetic_source_root(td)
            (root / 'docs').mkdir(exist_ok=True)
            (root / 'docs' / pr.EXCLUDED_DOCS[0]).write_bytes(b'x')
            out = td / 'out'
            out.mkdir()
            target = _build_source_zip(root, '0.5.0-test', out)
            with zipfile.ZipFile(target) as zf:
                names = set(zf.namelist())
            self.assertFalse(
                any(pr.EXCLUDED_DOCS[0] in n for n in names),
                '内部诊断文档不得进入 Source 包')


class TestForwardTools(unittest.TestCase):
    def test_forward_bins_listed_in_extra(self) -> None:
        for tool_bin in pr.FORWARD_TOOL_BINS.values():
            self.assertIn(tool_bin, pr.EXTRA_BIN_STEMS)

    def test_forward_bins_are_real_workspace_bins(self) -> None:
        workspace = _workspace_bin_stems()
        for tool_bin in pr.FORWARD_TOOL_BINS.values():
            self.assertIn(tool_bin, workspace)


CROSS_VERIFY = REPO_ROOT / 'installer' / 'cross-platform-verify.sh'
AUDIT_GLIB = REPO_ROOT / 'installer' / 'audit' / 'audit_glibc.py'


def _load_audit_module():
    spec = importlib.util.spec_from_file_location('audit_glibc', AUDIT_GLIB)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


def _extract_shell_func(text: str, name: str) -> str:
    start = text.index(name + '() {')
    brace = text.index('{', start)
    depth = 0
    for j in range(brace, len(text)):
        if text[j] == '{':
            depth += 1
        elif text[j] == '}':
            depth -= 1
            if depth == 0:
                return text[start:j + 1]
    raise ValueError(f'函数未闭合: {name}')


class TestCrossPlatformScript(unittest.TestCase):
    def setUp(self) -> None:
        self.text = CROSS_VERIFY.read_text(encoding='utf-8')
        windows_part, linux_part = self.text.split(
            '# --- Linux / macOS 分支', 1)
        self.windows_part = windows_part
        self.linux_part = linux_part

    def test_linux_sets_native_path(self) -> None:
        self.assertIn(
            'NATIVE_PATH=$(strip_posix_entries '
            '"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")',
            self.linux_part)
        self.assertIn('export PATH="$NATIVE_PATH"', self.linux_part)

    def test_linux_does_not_prepend_posix(self) -> None:
        # Linux 分支不得把仓库 bin/posix（Windows PE .exe）加入 PATH。
        self.assertNotIn('POSIX_DIR=', self.linux_part)
        self.assertNotIn('bin/posix;', self.linux_part)
        # Windows 分支才前置 bin\posix。
        self.assertIn('export PATH="$POSIX_DIR;$SRC_DIR;$PATH"',
                      self.windows_part)

    def test_strip_function_present(self) -> None:
        self.assertIn('strip_posix_entries() {', self.text)

    def test_strip_posix_entries_dynamic(self) -> None:
        # 解释器按平台选择：Windows 用仓库 bin/posix 的 busybox sh.exe；
        # POSIX（Linux/macOS）绝不能跑这个 Windows PE，优先 /bin/sh，其次 PATH 中的 sh。
        if os.name == 'nt':
            pe_sh = REPO_ROOT / 'bin' / 'posix' / 'sh.exe'
            shell = str(pe_sh) if pe_sh.exists() else shutil.which('sh')
            if not shell:
                self.skipTest('Windows 本机无 busybox sh.exe 与 PATH 中的 sh，跳过 shell 函数动态测试')
        else:
            shell = '/bin/sh' if Path('/bin/sh').exists() else shutil.which('sh')
            if not shell:
                self.skipTest('POSIX 环境无 sh，跳过 shell 函数动态测试')
        func = _extract_shell_func(self.text, 'strip_posix_entries')
        with tempfile.TemporaryDirectory() as td:
            func_path = Path(td) / 'func.sh'
            func_path.write_text(func, encoding='utf-8')
            mock = '/usr/local/bin:/opt/Mynux-Next/bin/posix:/usr/bin'
            proc = subprocess.run(
                [shell, '-c',
                 '. "$1"; printf %s "$(strip_posix_entries "$2")"',
                 '_', str(func_path), mock],
                capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertNotIn('bin/posix', proc.stdout)
            self.assertIn('/usr/local/bin', proc.stdout)
            self.assertIn('/usr/bin', proc.stdout)

    def test_linux_branch_uses_sh_not_exe(self) -> None:
        self.assertIn('*.exe)', self.linux_part)
        self.assertIn('command -v sh', self.linux_part)


class TestAuditDynamic(unittest.TestCase):
    def test_parse_version(self) -> None:
        audit = _load_audit_module()
        self.assertEqual(audit.parse_version('GLIBC_2.35'), (2, 35, 0))
        self.assertIsNone(audit.parse_version('GLIBC_2.35-rc'))

    def test_evaluate_dynamic_flags_conda(self) -> None:
        audit = _load_audit_module()
        a = audit.ElfAudit(path=Path('x'))
        a.runpath = ['/opt/miniconda3/lib']
        a.needed = ['libssl.so.3']
        audit.evaluate_dynamic(a)
        self.assertEqual(a.conda_rpath, ['/opt/miniconda3/lib'])

    def test_evaluate_dynamic_clean(self) -> None:
        audit = _load_audit_module()
        a = audit.ElfAudit(path=Path('x'))
        audit.evaluate_dynamic(a)
        self.assertEqual(a.conda_rpath, [])
        self.assertEqual(a.ssl_missing, [])

    def test_real_040_elfs_no_conda(self) -> None:
        # 只读核对 0.4.0 Linux 副本（若本机存在）：无 conda RPATH/RUNPATH 注入。
        sample = Path(r'D:\engineering\Mynux-Linux-mirror')
        if not sample.is_dir():
            self.skipTest('0.4.0 Linux 副本不在本机')
        audit = _load_audit_module()
        for rel in ('mynux', 'mynuxc', 'bin/mynux-bench', 'bin/mynux-perf'):
            p = sample / rel
            if not p.is_file():
                continue
            result = audit.scan_file(p)
            self.assertTrue(result.is_elf, f'{rel} 非 ELF')
            self.assertEqual(result.conda_rpath, [], rel)
            self.assertLessEqual(result.max_glibc or (0, 0, 0),
                                 (2, 35, 0), rel)


if __name__ == '__main__':
    unittest.main()
