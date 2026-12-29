# -*- coding: utf-8 -*-
"""
性能优化版（native JIT）复测专用路径与常量。
只读 integration-target release 二进制；不改动生产代码、既有 tests、docs。
复用 common.py 的进程执行 / SSH / 原始记录能力。
"""
import os
from pathlib import Path

from common import ROOT, INDEP

# ---- Windows integration-target release ----
WIN_PERF_ROOT = ROOT / ".work" / "integration-target" / "release"
WIN_MYNUX = WIN_PERF_ROOT / "mynux.exe"
WIN_PERF_BIN = WIN_PERF_ROOT / "mynux-perf.exe"
WIN_BENCH_BIN = WIN_PERF_ROOT / "mynux-bench.exe"
# 机器码证据由独立 runner 产出（debug 二进制随构建附带）
WIN_NATIVE_RUN = ROOT / ".work" / "integration-target" / "debug" / "mynux-native-run.exe"

# ---- Kali integration-target release ----
REMOTE_PERF_ROOT = "/home/kali/Mynux-Linux/.work/integration-target/release"
REMOTE_MYNUX = REMOTE_PERF_ROOT + "/mynux"
REMOTE_PERF_BIN = REMOTE_PERF_ROOT + "/mynux-perf"
REMOTE_NATIVE_RUN = "/home/kali/Mynux-Linux/.work/integration-target/debug/mynux-native-run"
REMOTE_INDEP = "/home/kali/Mynux-Linux/independent-tests"

# 复测输出（隔离 ROUND1 / 旧 RETEST）
PERF_RESULTS = INDEP / "results" / "perf-retest"
PERF_RAW = PERF_RESULTS / "raw"
PERF_CASES = INDEP / "cases" / "perf"
RT_CASES = INDEP / "redteam-040" / "cases"

# 三后端
BACKENDS = ("run", "vm", "native")


def perf_win_env():
    """Windows 子进程环境：posix 命令前置到 PATH（外部命令解析），关闭二次 glob。"""
    import os
    env = os.environ.copy()
    posix = ROOT / "bin" / "posix"
    env["PATH"] = str(posix) + os.pathsep + env.get("PATH", "")
    env["BB_GLOBBING"] = "0"
    return env


def ensure_dirs():
    PERF_RESULTS.mkdir(parents=True, exist_ok=True)
    PERF_RAW.mkdir(parents=True, exist_ok=True)
