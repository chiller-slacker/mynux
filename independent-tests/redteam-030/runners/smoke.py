# -*- coding: utf-8 -*-
"""冒烟：本地 run 侧快速跑全部 valid/boundary，列出非零退出与崩溃。"""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import *  # noqa

def main():
    import json as J
    for group in ("valid", "boundary"):
        mani = read_json(CASES / "lang" / group / "manifest.json")
        bad = []
        for c in mani:
            f = CASES / "lang" / group / f"{c['id']}.mynux"
            rec = run_process([str(WIN_MYNUX), "run", str(f)], cwd=str(ROOT),
                              env=win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)
            if rec["exit"] != c["expect_exit"] or rec["crashed"] or rec["timed_out"]:
                bad.append((c["id"], c["category"], rec["exit"], rec["timed_out"],
                            rec["crashed"], rec["stderr"][:120]))
        print(f"== {group}: {len(mani)} cases, mismatch={len(bad)}")
        for b in bad:
            print(b)

if __name__ == "__main__":
    main()
