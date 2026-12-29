# -*- coding: utf-8 -*-
"""
Mynux 0.3.0 性能优化版独立对抗复测（redteam-040）共享工具。
- 目标：.work/integration-target/release 集成二进制（本地 Windows + 远端 Kali）。
- 不修改生产源码、既有 tests、构建脚本、既有 redteam-030 报告/产物。
"""
import os
import re
import json
import subprocess
import time
from pathlib import Path

# ---------------------------------------------------------------------------
# 路径
# ---------------------------------------------------------------------------
ROOT = Path(r"C:\Users\Administrator\Desktop\Mynux")
INDEP = ROOT / "independent-tests"
RT = INDEP / "redteam-040"
CASES = RT / "cases"
RESULTS = RT / "results"
RAW = RESULTS / "raw"

WIN_REL = ROOT / ".work" / "integration-target" / "release"
WIN_MYNUX = WIN_REL / "mynux.exe"
WIN_PERF = WIN_REL / "mynux-perf.exe"
WIN_POSIX = ROOT / "bin" / "posix"
WIN_SH = WIN_POSIX / "sh.exe"

REMOTE_ROOT = "/home/kali/Mynux-Linux"
REMOTE_MYNUX = REMOTE_ROOT + "/.work/integration-target/release/mynux"
REMOTE_PERF = REMOTE_ROOT + "/.work/integration-target/release/mynux-perf"
REMOTE_DASH = "/usr/bin/dash"
REMOTE_RT = REMOTE_ROOT + "/independent-tests/redteam-040"

SSH_OPTS = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
REMOTE_HOST = "kali@kali"

# ---------------------------------------------------------------------------
# 固定种子
# ---------------------------------------------------------------------------
SEED_JIT = 2026122501
SEED_GUARD = 2026122502
SEED_GC = 2026122503
SEED_SHELL = 2026122504

DEFAULT_TIMEOUT = 15.0
ROBUST_TIMEOUT = 20.0
CRASH_EXIT_CODES = {-1073741819, -1073741818, -1073740791, 139, 136, 134, 132, 136}


def win_env():
    env = os.environ.copy()
    env["PATH"] = str(WIN_POSIX) + os.pathsep + str(ROOT) + os.pathsep + env.get("PATH", "")
    env["BB_GLOBBING"] = "0"
    return env


def normalize_text(data: bytes, strip_trailing_nl: bool = True) -> str:
    text = data.decode("utf-8", errors="replace")
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    if strip_trailing_nl:
        text = text.rstrip("\n")
    return text


def normalize_for_cross(text: str, platform: str) -> str:
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    if platform == "windows":
        text = re.sub(r"[A-Za-z]:[\\/][^\s:\"]*", "<PATH>", text)
    else:
        text = re.sub(r"/home/kali/[^\s:\"']*", "<PATH>", text)
    text = text.replace("\\", "/")
    return "\n".join(ln.rstrip() for ln in text.split("\n")).strip()


def run_process(argv, cwd=None, env=None, timeout=DEFAULT_TIMEOUT, stdin_data=None,
                stdin_null=False):
    start = time.monotonic()
    rec = {
        "argv": [str(a) for a in argv], "cwd": str(cwd) if cwd else None,
        "timeout": timeout, "timed_out": False, "crashed": False,
        "exit": None, "stdout": "", "stderr": "", "duration_s": None,
        "killed": False, "start_failed": None,
    }
    try:
        stdin = subprocess.DEVNULL if stdin_null else (
            subprocess.PIPE if stdin_data is not None else None)
        p = subprocess.Popen([str(a) for a in argv], cwd=str(cwd) if cwd else None,
                              env=env, stdin=stdin, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE)
        try:
            out, err = p.communicate(input=stdin_data, timeout=timeout)
            rec["exit"] = p.returncode
            rec["stdout"] = normalize_text(out)
            rec["stderr"] = normalize_text(err)
        except subprocess.TimeoutExpired:
            rec["timed_out"] = True
            rec["killed"] = True
            try:
                p.kill()
                out, err = p.communicate(timeout=5)
                rec["stdout"] = normalize_text(out)
                rec["stderr"] = normalize_text(err)
            except Exception:
                pass
            rec["exit"] = p.returncode if p.returncode is not None else -1
    except Exception as e:
        rec["start_failed"] = repr(e)
        rec["exit"] = -1
    rec["duration_s"] = round(time.monotonic() - start, 4)
    if rec["exit"] in CRASH_EXIT_CODES:
        rec["crashed"] = True
    return rec


def ssh_run(remote_cmd: str, timeout=DEFAULT_TIMEOUT):
    argv = ["ssh"] + SSH_OPTS + [REMOTE_HOST, remote_cmd]
    return run_process(argv, timeout=timeout, stdin_null=True)


def write_json(path: Path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2), encoding="utf-8")


def save_raw(prefix: str, cid: str, side: str, rec: dict):
    d = RAW / prefix
    d.mkdir(parents=True, exist_ok=True)
    (d / f"{prefix}_{cid}_{side}.json").write_text(
        json.dumps(rec, ensure_ascii=False, indent=2), encoding="utf-8")
