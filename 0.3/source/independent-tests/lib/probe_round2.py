# -*- coding: utf-8 -*-
"""临时探针：在新 release 上查看首轮分叉用例的 run/vm 双端退出码与输出。"""
import sys
from pathlib import Path
from common import ROOT, CASES, WIN_MYNUX, win_env, run_process

IDS = ["b_bind_01", "b_std_04", "b_coll_09", "b_coll_12",
       "b_bind_07", "b_bind_08", "b_enum_03"]


def main():
    for cid in IDS:
        f = CASES / "lang" / "boundary" / f"{cid}.mynux"
        for mode in ("run", "vm"):
            rec = run_process([str(WIN_MYNUX), mode, str(f)], cwd=str(ROOT),
                              env=win_env(), timeout=10, stdin_null=True)
            print(f"{cid} [{mode}] exit={rec['exit']} to={rec['timed_out']} crash={rec['crashed']}")
            print("  out:", repr(rec["stdout"][:120]))
            print("  err:", repr(rec["stderr"][:160]))


if __name__ == "__main__":
    main()
