# -*- coding: utf-8 -*-
"""既有 62 项基线（mynux test）本地与远端记录，仅作参照，不替代新用例。"""
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, RESULTS, WIN_MYNUX, win_env, run_process, ssh_run, write_json)  # noqa

SUM = re.compile(r"通过\s*(\d+)\s*，失败\s*(\d+)\s*，跳过\s*(\d+)")


def parse(text):
    m = SUM.search(text)
    if not m:
        return {"passed": None, "failed": None, "skipped": None}
    return {"passed": int(m.group(1)), "failed": int(m.group(2)), "skipped": int(m.group(3))}


def run_all():
    loc = run_process([str(WIN_MYNUX), "test"], cwd=str(ROOT), env=win_env(),
                      timeout=180.0, stdin_null=True)
    loc_summary = parse(loc["stdout"] + "\n" + loc["stderr"])

    rem = ssh_run("cd /home/kali/Mynux-Linux && ./mynux test", timeout=180.0)
    rem_summary = parse(rem["stdout"] + "\n" + rem["stderr"])

    out = {
        "local": {"exit": loc["exit"], "summary": loc_summary, "tail": loc["stdout"][-1500:]},
        "remote": {"exit": rem["exit"], "summary": rem_summary, "tail": rem["stdout"][-1500:]},
    }
    write_json(RESULTS / "retest-baseline.json", out)
    return out


if __name__ == "__main__":
    out = run_all()
    print("baseline local:", out["local"]["summary"], "exit", out["local"]["exit"])
    print("baseline remote:", out["remote"]["summary"], "exit", out["remote"]["exit"])
