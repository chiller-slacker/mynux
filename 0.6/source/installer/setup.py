#!/usr/bin/env python3
"""Mynux 0.6 安装引导程序（单文件、零外部依赖）。

用法：
    python setup.py                     交互式安装（自动选择用户级目录）
    python setup.py --scope system      系统级安装（Windows 写 Program Files，需管理员）
    python setup.py --yes               非交互，全部用默认值
    python setup.py --uninstall --yes   卸载（只删本程序登记的文件）
    python setup.py --dry-run           只打印将要做什么

设计约束（与 0.5 的 Inno Setup / .run 安装器保持同一套行为）：
  * 不写注册表以外的系统位置；Windows 只写 HKCU（或 HKLM，系统级时）下的本产品键。
  * PATH 只追加/移除本程序自己的条目，不清空、不重排用户原有 PATH。
  * 卸载只删除安装时登记的文件与目录，不碰用户自己的项目。
  * 不覆盖已有的用户文件；重复安装按覆盖升级处理。
  * 源材料是本脚本同目录（或 --stage 指定）的发布文件，不联网下载。

这是 0.6 的正式安装引导程序。0.5 使用的 Inno Setup 需要构建机装有 ISCC.exe，
而 0.6 要求安装器可以在任何一台干净的机器上直接运行，因此改为自包含脚本：
Windows 上由 setup.cmd 用系统自带 Python 启动，Linux 上 setup.sh 直接执行。
"""

from __future__ import annotations

import argparse
import os
import platform
import shutil
import stat
import subprocess
import sys
from pathlib import Path

APP_NAME = "Mynux"
VERSION = "0.6.0"
MANIFEST_NAME = ".mynux-install-manifest"

# 发布目录中属于「运行时必需」的条目。其余（examples/tests/docs）按选项安装。
REQUIRED_FILES = ["mynux", "mynux.exe", "mynuxc.exe", "mynux.cmd", "mynux.ps1", "mynux.toml"]
TOOL_FILES = [
    "mynux-lsp", "mynux-lsp.exe",
    "mynux-dbg", "mynux-dbg.exe",
    "mynux-prof", "mynux-prof.exe",
    "mynux-aot", "mynux-aot.exe",
]
OPTIONAL_DIRS = ["examples", "tests", "docs", "bin"]


def is_windows() -> bool:
    return os.name == "nt"


def default_prefix(scope: str) -> Path:
    if is_windows():
        if scope == "system":
            return Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / APP_NAME
        base = os.environ.get("LOCALAPPDATA") or str(Path.home() / "AppData" / "Local")
        return Path(base) / APP_NAME
    if scope == "system":
        return Path("/usr/local")
    data = os.environ.get("XDG_DATA_HOME") or str(Path.home() / ".local" / "share")
    return Path(data) / "mynux"


def default_bin_dir(prefix: Path, scope: str) -> Path:
    """Where the launcher symlinks/shims go so `mynux` is on PATH."""
    if is_windows():
        return prefix  # PATH entry is the install dir itself
    return Path("/usr/local/bin") if scope == "system" else Path.home() / ".local" / "bin"


def say(msg: str) -> None:
    print(msg, flush=True)


# --------------------------------------------------------------------------
# staging discovery
# --------------------------------------------------------------------------

def find_stage(explicit: str | None, here: Path) -> Path:
    """Locate the directory holding the release binaries."""
    if explicit:
        p = Path(explicit).resolve()
        if not p.is_dir():
            raise SystemExit(f"指定的安装源目录不存在：{p}")
        return p
    # The script usually sits next to (or one level inside) the release tree.
    for cand in (here, here.parent, here / "payload", here.parent / "payload"):
        if find_binary(cand):
            return cand
    raise SystemExit(
        "找不到发布文件。请把本脚本放在 Mynux 发布目录内，或用 --stage <目录> 指定。"
    )


def find_binary(d: Path) -> Path | None:
    for name in ("mynux.exe", "mynux"):
        p = d / name
        if p.is_file():
            return p
    return None


# --------------------------------------------------------------------------
# PATH handling (append-only, reversible)
# --------------------------------------------------------------------------

def windows_path_entry(prefix: Path) -> str:
    return str(prefix)


def read_user_path_windows() -> str:
    import winreg  # noqa: F401  (imported here so non-Windows never needs it)
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment", 0, winreg.KEY_READ) as k:
        try:
            val, _ = winreg.QueryValueEx(k, "Path")
            return val
        except FileNotFoundError:
            return ""


def add_to_path_windows(prefix: Path, dry: bool) -> bool:
    entry = windows_path_entry(prefix)
    current = read_user_path_windows()
    parts = [p for p in current.split(";") if p]
    if any(Path(p).resolve() == Path(entry).resolve() for p in parts if p and os.path.isdir(p)):
        say(f"PATH 已包含 {entry}，跳过")
        return False
    new = ";".join(parts + [entry]) if parts else entry
    say(f"PATH 追加：{entry}")
    if not dry:
        import winreg
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment", 0, winreg.KEY_SET_VALUE) as k:
            winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, new)
    return True


def remove_from_path_windows(prefix: Path, dry: bool) -> bool:
    entry = windows_path_entry(prefix)
    current = read_user_path_windows()
    parts = [p for p in current.split(";") if p]
    keep = [p for p in parts if not (p and os.path.normcase(os.path.normpath(p)) ==
                                    os.path.normcase(os.path.normpath(entry)))]
    if len(keep) == len(parts):
        return False
    say(f"PATH 移除：{entry}")
    if not dry:
        import winreg
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment", 0, winreg.KEY_SET_VALUE) as k:
            winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, ";".join(keep))
    return True


PROFILE_BEGIN = "# >>> mynux path >>>"
PROFILE_END = "# <<< mynux path <<<"


def posix_profile() -> Path:
    shell = os.environ.get("SHELL", "")
    if shell.endswith("zsh"):
        return Path.home() / ".zshrc"
    if shell.endswith("fish"):
        return Path.home() / ".config" / "fish" / "config.fish"
    return Path.home() / ".bashrc"


def add_to_path_posix(bin_dir: Path, dry: bool) -> bool:
    prof = posix_profile()
    block = f'{PROFILE_BEGIN}\nexport PATH="{bin_dir}:$PATH"\n{PROFILE_END}\n'
    try:
        existing = prof.read_text(encoding="utf-8", errors="replace")
    except FileNotFoundError:
        existing = ""
    if PROFILE_BEGIN in existing:
        say(f"{prof} 已有 mynux PATH 块，跳过")
        return False
    say(f"向 {prof} 追加 PATH 块：{bin_dir}")
    if not dry:
        with prof.open("a", encoding="utf-8") as fh:
            if existing and not existing.endswith("\n"):
                fh.write("\n")
            fh.write(block)
    return True


def remove_from_path_posix(dry: bool) -> bool:
    prof = posix_profile()
    try:
        text = prof.read_text(encoding="utf-8", errors="replace")
    except FileNotFoundError:
        return False
    if PROFILE_BEGIN not in text:
        return False
    out = []
    skipping = False
    for line in text.splitlines(keepends=True):
        if line.strip() == PROFILE_BEGIN:
            skipping = True
            continue
        if line.strip() == PROFILE_END:
            skipping = False
            continue
        if not skipping:
            out.append(line)
    say(f"从 {prof} 移除 mynux PATH 块")
    if not dry:
        prof.write_text("".join(out), encoding="utf-8")
    return True


# --------------------------------------------------------------------------
# file installation
# --------------------------------------------------------------------------

def install_tree(src: Path, prefix: Path, with_optional: bool) -> list[str]:
    """Copy the release into `prefix`; return the list of relative paths installed."""
    installed: list[str] = []
    prefix.mkdir(parents=True, exist_ok=True)

    def copy_file(p: Path, rel: Path) -> None:
        dst = prefix / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(p, dst)
        installed.append(str(rel))

    for name in REQUIRED_FILES + TOOL_FILES:
        p = src / name
        if p.is_file():
            copy_file(p, Path(name))

    if with_optional:
        for dname in OPTIONAL_DIRS:
            d = src / dname
            if not d.is_dir():
                continue
            for p in d.rglob("*"):
                if p.is_file():
                    copy_file(p, Path(d_name_rel(dname, p, d)))
    return installed


def d_name_rel(dname: str, p: Path, base: Path) -> str:
    return os.path.join(dname, str(p.relative_to(base)))


def make_launcher_symlinks(prefix: Path, bin_dir: Path) -> list[str]:
    """On POSIX, link the tools into bin_dir so they are on PATH."""
    created: list[str] = []
    bin_dir.mkdir(parents=True, exist_ok=True)
    for name in ("mynux", "mynux-lsp", "mynux-dbg", "mynux-prof", "mynux-aot"):
        target = prefix / name
        if not target.is_file():
            continue
        link = bin_dir / name
        if link.is_symlink() or link.exists():
            try:
                link.unlink()
            except OSError:
                continue
        try:
            link.symlink_to(target)
            created.append(str(link))
        except OSError:
            # Fall back to a tiny wrapper if symlinks are unavailable.
            wrapper = bin_dir / name
            wrapper.write_text(f'#!/bin/sh\nexec "{target}" "$@"\n', encoding="utf-8")
            wrapper.chmod(0o755)
            created.append(str(wrapper))
    return created


def write_manifest(prefix: Path, files: list[str], links: list[str], scope: str) -> None:
    lines = [f"version={VERSION}", f"scope={scope}"]
    lines += [f"file={f}" for f in files]
    lines += [f"link={f}" for f in links]
    (prefix / MANIFEST_NAME).write_text("\n".join(lines) + "\n", encoding="utf-8")


def read_manifest(prefix: Path) -> list[str]:
    mf = prefix / MANIFEST_NAME
    try:
        return mf.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return []


def uninstall(prefix: Path, bin_dir: Path, dry: bool) -> int:
    lines = read_manifest(prefix)
    if not lines:
        say(f"在 {prefix} 找不到安装登记（{MANIFEST_NAME}），无法确定该删什么。")
        say("为避免误删用户文件，卸载中止。如确认要移除，请手动删除该目录。")
        return 1
    files = [l[5:] for l in lines if l.startswith("file=")]
    links = [l[5:] for l in lines if l.startswith("link=")]
    scope = next((l[6:] for l in lines if l.startswith("scope=")), "user")

    removed = 0
    for f in files:
        p = prefix / f
        if p.is_file():
            if dry:
                say(f"将删除 {p}")
            else:
                p.unlink()
            removed += 1
    for l in links:
        p = Path(l)
        if p.is_symlink() or p.exists():
            if dry:
                say(f"将删除 {p}")
            else:
                try:
                    p.unlink()
                except OSError:
                    pass
            removed += 1

    if is_windows():
        remove_from_path_windows(prefix, dry)
    else:
        remove_from_path_posix(dry)

    # Clean up directories, deepest first, only when empty.
    dirs = {p.parent for p in (prefix / f for f in files)}
    for d in sorted(dirs, key=lambda x: len(str(x)), reverse=True):
        try:
            if not dry:
                d.rmdir()
        except OSError:
            pass
    try:
        if not dry:
            (prefix / MANIFEST_NAME).unlink()
            prefix.rmdir()
    except OSError:
        pass

    say(f"已移除 {removed} 个文件。用户项目与 examples 备份未受影响。")
    if not is_windows():
        say("提示：PATH 块已从 shell 配置移除，重新打开终端后生效。")
    return 0


# --------------------------------------------------------------------------
# post-install self check
# --------------------------------------------------------------------------

def verify(prefix: Path) -> bool:
    binp = prefix / ("mynux.exe" if is_windows() else "mynux")
    if not binp.is_file():
        say(f"自检失败：找不到 {binp}")
        return False
    try:
        out = subprocess.run(
            [str(binp), "--version"],
            capture_output=True, text=True, timeout=30,
            encoding="utf-8", errors="replace",
        )
    except Exception as e:  # noqa: BLE001
        say(f"自检失败：无法运行 {binp}：{e}")
        return False
    if out.returncode != 0 or VERSION not in (out.stdout or ""):
        say(f"自检失败：`{binp} --version` 返回 {out.returncode}")
        say((out.stdout or "").strip())
        say((out.stderr or "").strip())
        return False
    say(f"自检通过：{out.stdout.strip().splitlines()[0]}")
    return True


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------

def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(
        prog="setup.py",
        description=f"{APP_NAME} {VERSION} 安装引导程序",
    )
    ap.add_argument("--stage", help="发布文件所在目录（默认与脚本同目录）")
    ap.add_argument("--prefix", help="安装目录（默认按 --scope 推导）")
    ap.add_argument("--bin-dir", help="POSIX 启动脚本目录（默认 ~/.local/bin 或 /usr/local/bin）")
    ap.add_argument("--scope", choices=["user", "system"], default="user")
    ap.add_argument("--yes", "-y", action="store_true", help="非交互")
    ap.add_argument("--dry-run", action="store_true", help="只打印计划")
    ap.add_argument("--uninstall", action="store_true", help="卸载")
    ap.add_argument("--no-path", action="store_true", help="不修改 PATH")
    ap.add_argument("--no-examples", action="store_true", help="不安装 examples/tests/docs")
    args = ap.parse_args(argv)

    here = Path(__file__).resolve().parent
    scope = args.scope
    prefix = Path(args.prefix).resolve() if args.prefix else default_prefix(scope)
    bin_dir = Path(args.bin_dir).resolve() if args.bin_dir else default_bin_dir(prefix, scope)

    if args.uninstall:
        if not args.yes:
            say(f"将从 {prefix} 卸载 {APP_NAME}。确认？[y/N] ", )
            try:
                if input().strip().lower() not in ("y", "yes"):
                    say("已取消。")
                    return 0
            except EOFError:
                say("非交互环境，已取消（加 --yes 以确认）。")
                return 0
        return uninstall(prefix, bin_dir, args.dry_run)

    stage = find_stage(args.stage, here)
    say(f"{APP_NAME} {VERSION} 安装")
    say(f"  源目录：{stage}")
    say(f"  安装到：{prefix}")
    if not is_windows():
        say(f"  启动链接：{bin_dir}")
    if not args.yes:
        say("确认安装？[Y/n] ")
        try:
            if input().strip().lower() in ("n", "no"):
                say("已取消。")
                return 0
        except EOFError:
            pass

    if args.dry_run:
        say("[干跑] 不写入任何文件")
        return 0

    files = install_tree(stage, prefix, with_optional=not args.no_examples)
    say(f"已安装 {len(files)} 个文件")

    links: list[str] = []
    if not is_windows():
        links = make_launcher_symlinks(prefix, bin_dir)
        say(f"已创建 {len(links)} 个启动链接")

    if not args.no_path:
        if is_windows():
            add_to_path_windows(prefix, False)
        else:
            add_to_path_posix(bin_dir, False)

    write_manifest(prefix, files, links, scope)

    if not verify(prefix):
        say("安装已完成但自检失败，请检查上面的输出。")
        return 1

    say("")
    say("安装完成。验证：")
    if is_windows():
        say(f'  "{prefix / "mynux.exe"}" --version')
        say(f'  "{prefix / "mynux.cmd"}" test')
        say("（新开一个终端窗口后 PATH 生效）")
    else:
        say("  mynux --version        # 重开终端后")
        say(f"  {prefix}/mynux test")
    say("")
    say("入门：mynux run examples/hello.mynux")
    say("卸载：python setup.py --uninstall --yes")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
