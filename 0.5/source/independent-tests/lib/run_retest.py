# -*- coding: utf-8 -*-
"""
复测编排器（ROUND2）：在新 release 上全量重跑四类执行器，原始记录与汇总 JSON
隔离到 results/retest/，不覆盖 ROUND1 的 results/ 与 results/raw/。

执行顺序：lang(run vs VM) -> shell(ash/dash) -> cross(win vs kali) -> robust。
"""
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

# 必须在 import common / 执行器之前设置输出目录覆盖。
INDEP = HERE.parent
os.environ["MYNUX_IT_OUT"] = str(INDEP / "results" / "retest")

import common  # noqa: E402
import run_lang  # noqa: E402
import run_shell  # noqa: E402
import run_cross  # noqa: E402
import run_robust  # noqa: E402


def main():
    print("=== ② lang run vs VM ===")
    lang = run_lang.run_all()
    print("lang:", run_lang.summarize(lang)[0])

    print("=== ① shell diff ===")
    shell = run_shell.run_all()
    print("shell:", run_shell.summarize(shell)[0])

    print("=== ③ cross platform ===")
    cross = run_cross.run_all()
    print("cross:", run_cross.summarize(cross)[0])

    print("=== ④ robust ===")
    robust = run_robust.run_all()
    print("robust:", run_robust.summarize(robust))


if __name__ == "__main__":
    main()
