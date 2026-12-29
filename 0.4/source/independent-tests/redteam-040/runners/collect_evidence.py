# -*- coding: utf-8 -*-
"""采集基线（mynux test 90/90）与 perf 双后端合法 JSON 证据，写入 evidence.json。
不修改生产源码/既有报告。"""
import json
import statistics
import sys
import re
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, RESULTS, WIN_MYNUX, WIN_PERF, win_env, run_process, ssh_run,
                    write_json)  # noqa: E402

SUM = re.compile(r"通过\s*(\d+)\s*，失败\s*(\d+)\s*，跳过\s*(\d+)")


def parse_summary(text):
    m = SUM.search(text)
    if not m:
        return {"passed": None, "failed": None, "skipped": None}
    return {"passed": int(m.group(1)), "failed": int(m.group(2)), "skipped": int(m.group(3))}


def perf_one(exe, backend, remote=False):
    if remote:
        rec = ssh_run(f"{exe} --backend {backend} --warmup 3 --repeats 15", timeout=120.0)
    else:
        rec = run_process([str(exe), "--backend", backend, "--warmup", "3", "--repeats", "15"],
                          cwd=str(ROOT), env=win_env(), timeout=120.0, stdin_null=True)
    valid = True
    parsed = None
    try:
        parsed = json.loads(rec["stdout"])
    except Exception as e:
        valid = False
        parsed = {"parse_error": repr(e)}
    runs = parsed.get("per_run_ms", []) if valid else []
    return {
        "backend": backend, "valid_json": valid,
        "algorithm": parsed.get("algorithm") if valid else None,
        "result": parsed.get("result") if valid else None,
        "ok": parsed.get("ok") if valid else None,
        "checksum": parsed.get("checksum") if valid else None,
        "expected_total": parsed.get("expected_total") if valid else None,
        "samples": len(runs),
        "median_ms": round(statistics.median(runs), 6) if runs else None,
        "exit": rec["exit"], "timed_out": rec["timed_out"], "crashed": rec["crashed"],
        "stdout": rec["stdout"], "stderr": rec["stderr"],
    }


def main():
    loc = run_process([str(WIN_MYNUX), "test"], cwd=str(ROOT), env=win_env(),
                      timeout=180.0, stdin_null=True)
    rem = ssh_run("cd /home/kali/Mynux-Linux && ./.work/integration-target/release/mynux test",
                  timeout=180.0)
    ver_loc = run_process([str(WIN_MYNUX), "--version"], cwd=str(ROOT), env=win_env(),
                          timeout=30.0, stdin_null=True)
    ver_rem = ssh_run("/home/kali/Mynux-Linux/.work/integration-target/release/mynux --version",
                      timeout=30.0)
    perf_local = {b: perf_one(WIN_PERF, b) for b in ("treewalk", "vm")}
    PERF_REMOTE = "/home/kali/Mynux-Linux/.work/integration-target/release/mynux-perf"
    perf_remote = {b: perf_one(PERF_REMOTE, b, remote=True) for b in ("treewalk", "vm")}

    evidence = {
        "version": {
            "local": ver_loc["stdout"].strip(),
            "remote": ver_rem["stdout"].strip(),
        },
        "baseline": {
            "local": {"exit": loc["exit"], "summary": parse_summary(loc["stdout"] + "\n" + loc["stderr"])},
            "remote": {"exit": rem["exit"], "summary": parse_summary(rem["stdout"] + "\n" + rem["stderr"])},
        },
        "perf": {"local": perf_local, "remote": perf_remote},
    }
    write_json(RESULTS / "evidence.json", evidence)
    print("baseline local:", evidence["baseline"]["local"]["summary"])
    print("baseline remote:", evidence["baseline"]["remote"]["summary"])
    for plat, pe in (("local", perf_local), ("remote", perf_remote)):
        for b, v in pe.items():
            print(plat, b, "valid=", v["valid_json"], "result=", v["result"], "ok=", v["ok"])


if __name__ == "__main__":
    main()
