# -*- coding: utf-8 -*-
"""
0.4.0 候选最终复测（final-040）公共配置。
- 输出目录隔离到 independent-tests/results/final-040/，不覆盖 raw / retest / perf-retest。
- 复用 common 的进程/SSH/原始记录能力与 perf_common 的双端 release 路径。
必须在导入 common 之前设置 MYNUX_IT_OUT。
"""
import os
from pathlib import Path

from common import INDEP  # noqa: F401

FINAL_DIR = INDEP / "results" / "final-040"
FINAL_RAW = FINAL_DIR / "raw"
os.environ["MYNUX_IT_OUT"] = str(FINAL_DIR)

# common 已在上方导入；为让 RESULTS/RAW 指向 final-040，重新计算。
import common  # noqa: E402
from common import ROOT  # noqa: E402
from perf_common import (WIN_MYNUX, WIN_PERF_BIN, WIN_BENCH_BIN, WIN_NATIVE_RUN,
                         REMOTE_MYNUX, REMOTE_PERF_BIN, REMOTE_NATIVE_RUN,
                         REMOTE_INDEP, perf_win_env)  # noqa: E402

common.RESULTS = FINAL_DIR
common.RAW = FINAL_RAW
RESULTS = FINAL_DIR
RAW = FINAL_RAW


def ensure_dirs():
    FINAL_DIR.mkdir(parents=True, exist_ok=True)
    FINAL_RAW.mkdir(parents=True, exist_ok=True)
