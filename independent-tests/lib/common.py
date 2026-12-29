# -*- coding: utf-8 -*-
"""
共享工具：路径、进程执行（带超时）、输出规范化、记录结构、SSH 远端执行。
独立验收测试代理使用；不修改任何生产源码、既有 tests 或构建脚本。
"""
import os
import re
import subprocess
import time
import json
import shlex
from pathlib import Path

# ---------------------------------------------------------------------------
# 路径与环境常量
# ---------------------------------------------------------------------------
ROOT = Path(r"C:\Users\Administrator\Desktop\Mynux")
INDEP = ROOT / "independent-tests"
CASES = INDEP / "cases"
# 输出目录可由环境变量覆盖（复测时隔离 ROUND1 与 retest 原始记录/汇总 JSON）。
_OUTDIR = Path(os.environ.get("MYNUX_IT_OUT", str(INDEP / "results")))
RESULTS = _OUTDIR
REPORTS = INDEP / "reports"
RAW = _OUTDIR / "raw"

WIN_MYNUX = ROOT / "mynux.exe"
WIN_POSIX = ROOT / "bin" / "posix"
WIN_SH = WIN_POSIX / "sh.exe"          # BusyBox ash，Windows 参考 shell

REMOTE_HOST = "kali@kali"
REMOTE_ROOT = "/home/kali/Mynux-Linux"
REMOTE_MYNUX = REMOTE_ROOT + "/mynux"
REMOTE_DASH = "/usr/bin/dash"
REMOTE_INDEP = REMOTE_ROOT + "/independent-tests"

SSH_OPTS = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]

# 固定随机种子（验收可复现）
SEED_SHELL = 2026122401
SEED_LANG_VALID = 2026122402
SEED_LANG_BOUNDARY = 2026122403
SEED_CROSS = 2026122404
SEED_ROBUST = 2026122405

# 每进程超时（秒）。健壮性/递归用例单独给更短超时。
DEFAULT_TIMEOUT = 15.0
ROBUST_TIMEOUT = 20.0
HANG_TIMEOUT = 8.0

# 退出码中可能表示崩溃的掩码（Windows 访问冲突 0xC0000005，段错误 0x80000003 等）
CRASH_EXIT_CODES = {
    -1073741819,  # 0xC0000005 STATUS_ACCESS_VIOLATION
    -1073741818,  # 0xC0000002? 通用
    -1073740791,  # 0xC0000409
    139,          # SIGSEGV (Linux 128+11)
    136,          # SIGFPE
    134,          # SIGABRT
}


def win_env():
    """构造 Windows 子进程环境：posix 命令前置到 PATH，关闭 BusyBox 二次 glob。"""
    env = os.environ.copy()
    env["PATH"] = str(WIN_POSIX) + os.pathsep + str(ROOT) + os.pathsep + env.get("PATH", "")
    env["BB_GLOBBING"] = "0"
    return env


def normalize_text(data: bytes, strip_trailing_nl: bool = True) -> str:
    """规范化进程输出：CRLF -> LF；可选去掉末尾多余换行（与 capture 语义对齐前先保守）。"""
    text = data.decode("utf-8", errors="replace")
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    if strip_trailing_nl:
        text = text.rstrip("\n")
    return text


def normalize_for_cross(text: str, platform: str) -> str:
    """跨平台比较前规范化：去掉两端空白、把绝对工作目录/盘符路径归一为 <CWD>。"""
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    if platform == "windows":
        text = re.sub(r"[A-Za-z]:[\\/][^\s:\"]*", "<PATH>", text)
    else:
        text = re.sub(r"/home/kali/[^\s:\"']*", "<PATH>", text)
    # 统一路径分隔符
    text = text.replace("\\", "/")
    lines = [ln.rstrip() for ln in text.split("\n")]
    return "\n".join(lines).strip()


def run_process(argv, cwd=None, env=None, timeout=DEFAULT_TIMEOUT, stdin_data=None,
                stdin_null=False):
    """执行单个进程，记录原始 stdout/stderr/exit/耗时/超时/崩溃标志。不抛超时异常。"""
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
    except Exception as e:  # 启动失败
        rec["start_failed"] = repr(e)
        rec["exit"] = -1
    rec["duration_s"] = round(time.monotonic() - start, 4)
    if rec["exit"] in CRASH_EXIT_CODES:
        rec["crashed"] = True
    return rec


def ssh_run(remote_cmd: str, timeout=DEFAULT_TIMEOUT, stdin_data=None):
    """经 BatchMode SSH 在远端执行命令。remote_cmd 为远端 shell 字符串。"""
    argv = ["ssh"] + SSH_OPTS + [REMOTE_HOST, remote_cmd]
    return run_process(argv, timeout=timeout, stdin_data=stdin_data)


def remote_upload(local: Path, remote_rel: str):
    """把本地文件上传到远端 independent-tests 下；返回远端绝对路径。"""
    remote = REMOTE_INDEP + "/" + remote_rel
    r = subprocess.run(
        ["scp"] + SSH_OPTS + [str(local), f"{REMOTE_HOST}:{remote}"],
        capture_output=True, text=True, timeout=30,
    )
    if r.returncode != 0:
        raise RuntimeError(f"scp 失败: {r.stderr}")
    return remote


def remote_mkdir(remote_rel: str):
    ssh_run(f"mkdir -p {REMOTE_INDEP}/{remote_rel}")


def write_json(path: Path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2), encoding="utf-8")


def read_json(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def save_raw(prefix: str, name: str, side: str, rec: dict):
    """保存每条进程的原始 stdout/stderr/exit 到 results/raw，便于事后佐证。"""
    d = RAW / prefix
    d.mkdir(parents=True, exist_ok=True)
    stem = f"{prefix}_{name}_{side}"
    (d / f"{stem}.json").write_text(
        json.dumps(rec, ensure_ascii=False, indent=2), encoding="utf-8")
    return d / f"{stem}.json"
