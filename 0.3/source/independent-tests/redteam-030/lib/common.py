# -*- coding: utf-8 -*-
"""
Mynux 0.3.0 独立对抗测试 —— 共享工具（不修改任何生产源码 / 既有 tests / 构建脚本 / docs）。

覆盖：
  * 路径与固定随机种子（可复现）
  * 带超时的单进程执行（stdout/stderr/exit/耗时/超时/崩溃标志，不抛超时异常）
  * 输出规范化（CRLF→LF；跨平台路径归一）
  * SSH BatchMode 远端执行与 scp 上传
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
RT = INDEP / "redteam-030"
CASES = RT / "cases"
RESULTS = RT / "results"
RAW = RESULTS / "retest-raw"

WIN_MYNUX = ROOT / "mynux.exe"
WIN_MYNUXC = ROOT / "mynuxc.exe"
WIN_POSIX = ROOT / "bin" / "posix"
WIN_SH = WIN_POSIX / "sh.exe"  # BusyBox-w32 ash，Windows 参考 shell

REMOTE_HOST = "kali@kali"
REMOTE_ROOT = "/home/kali/Mynux-Linux"
REMOTE_MYNUX = REMOTE_ROOT + "/mynux"
REMOTE_DASH = "/usr/bin/dash"
REMOTE_RT = REMOTE_ROOT + "/independent-tests/redteam-030"

SSH_OPTS = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]

# ---------------------------------------------------------------------------
# 固定随机种子（本轮全新，独立于既有 2026122401..05）
# ---------------------------------------------------------------------------
SEED_SHELL = 2026122411
SEED_LANG_VALID = 2026122412
SEED_LANG_BOUNDARY = 2026122413
SEED_ROBUST = 2026122414
SEED_CROSS = 2026122415

# ---------------------------------------------------------------------------
# 超时（秒）
# ---------------------------------------------------------------------------
DEFAULT_TIMEOUT = 15.0
ROBUST_TIMEOUT = 20.0
HANG_TIMEOUT = 8.0

# 可能表示崩溃的退出码（Windows 访问冲突 / Linux 信号终止）
CRASH_EXIT_CODES = {
    -1073741819,  # 0xC0000005 STATUS_ACCESS_VIOLATION
    -1073741818,  # 0xC0000002
    -1073740791,  # 0xC0000409
    139,          # SIGSEGV
    136,          # SIGFPE
    134,          # SIGABRT
    132,          # SIGILL
}


def win_env():
    """Windows 子进程环境：posix 命令前置 PATH，关闭 BusyBox 二次 glob。"""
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
    """跨平台比较前规范化：去两端空白、绝对路径归一、分隔符统一。"""
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    if platform == "windows":
        text = re.sub(r"[A-Za-z]:[\\/][^\s:\"]*", "<PATH>", text)
    else:
        text = re.sub(r"/home/kali/[^\s:\"']*", "<PATH>", text)
    text = text.replace("\\", "/")
    lines = [ln.rstrip() for ln in text.split("\n")]
    return "\n".join(lines).strip()


def run_process(argv, cwd=None, env=None, timeout=DEFAULT_TIMEOUT, stdin_data=None,
                stdin_null=False):
    """执行单进程，记录原始 stdout/stderr/exit/耗时/超时/崩溃。超时不抛异常。"""
    start = time.monotonic()
    rec = {
        "argv": [str(a) for a in argv],
        "cwd": str(cwd) if cwd else None,
        "timeout": timeout,
        "timed_out": False,
        "crashed": False,
        "exit": None,
        "stdout": "",
        "stderr": "",
        "duration_s": None,
        "killed": False,
        "start_failed": None,
    }
    try:
        stdin = subprocess.DEVNULL if stdin_null else (
            subprocess.PIPE if stdin_data is not None else None)
        p = subprocess.Popen(
            [str(a) for a in argv],
            cwd=str(cwd) if cwd else None,
            env=env,
            stdin=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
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


def ssh_run(remote_cmd: str, timeout=DEFAULT_TIMEOUT, stdin_data=None):
    """经 BatchMode SSH 在远端执行 shell 命令。"""
    argv = ["ssh"] + SSH_OPTS + [REMOTE_HOST, remote_cmd]
    return run_process(argv, timeout=timeout, stdin_data=stdin_data)


def scp_upload(local: Path, remote_rel: str, remote_is_dir: bool = True):
    remote = REMOTE_RT + "/" + remote_rel
    r = subprocess.run(
        ["scp"] + SSH_OPTS + [str(local), f"{REMOTE_HOST}:{remote}"],
        capture_output=True, text=True, timeout=60,
    )
    if r.returncode != 0:
        raise RuntimeError(f"scp 失败: {r.stderr}")
    return remote


def ssh_mkdir(remote_rel: str):
    ssh_run(f"mkdir -p {REMOTE_RT}/{remote_rel}")


def write_json(path: Path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2), encoding="utf-8")


def read_json(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def save_raw(prefix: str, name: str, side: str, rec: dict):
    d = RAW / prefix
    d.mkdir(parents=True, exist_ok=True)
    stem = f"{prefix}_{name}_{side}"
    (d / f"{stem}.json").write_text(
        json.dumps(rec, ensure_ascii=False, indent=2), encoding="utf-8")
    return d / f"{stem}.json"
