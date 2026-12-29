# -*- coding: utf-8 -*-
"""最终增量修复后的独立复核采集：v23、prime tree/vm、mynux-perf 双后端合法 JSON。
仅记录证据，不改生产源码。结果写入 results/final-incremental.json。
"""
import json
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, RESULTS, WIN_MYNUX, win_env, run_process, ssh_run, write_json)  # noqa

V23 = ROOT / "tests" / "vm" / "v23_typed_bare_ident_resolve.mynux"
PRIME = ROOT / "benchmarks" / "performance" / "algo" / "prime.mynux"
PERF = ROOT / "bin" / "mynux-perf.exe"

EXPECT_PRIME = "primes: 303"


def run_local(mode, script):
    return run_process([str(WIN_MYNUX), mode, str(script)], cwd=str(ROOT),
                       env=win_env(), timeout=30.0, stdin_null=True)


def run_remote(mode, script_rel):
    rec = ssh_run(f"cd /home/kali/Mynux-Linux && ./mynux {mode} {script_rel}", timeout=30.0)
    return rec


def check_v23():
    run = run_local("run", V23)
    vm = run_local("vm", V23)
    agree = run["stdout"] == vm["stdout"] and run["exit"] == vm["exit"] == 0
    return {
        "id": "v23_typed_bare_ident_resolve",
        "source": str(V23),
        "run": {"exit": run["exit"], "stdout": run["stdout"], "stderr": run["stderr"]},
        "vm": {"exit": vm["exit"], "stdout": vm["stdout"], "stderr": vm["stderr"]},
        "tree_vm_agree": agree,
        "verdict": "PASS" if agree else "FAIL",
    }


def check_prime():
    run = run_local("run", PRIME)
    vm = run_local("vm", PRIME)
    remote_run = run_remote("run", "benchmarks/performance/algo/prime.mynux")
    remote_vm = run_remote("vm", "benchmarks/performance/algo/prime.mynux")
    local_ok = (run["exit"] == vm["exit"] == 0 and
                run["stdout"].strip() == vm["stdout"].strip() == EXPECT_PRIME)
    remote_ok = (remote_run["exit"] == remote_vm["exit"] == 0 and
                 remote_run["stdout"].strip() == remote_vm["stdout"].strip() == EXPECT_PRIME)
    return {
        "id": "prime_mynux",
        "source": str(PRIME),
        "expected": EXPECT_PRIME,
        "local": {"run": {"exit": run["exit"], "stdout": run["stdout"]},
                  "vm": {"exit": vm["exit"], "stdout": vm["stdout"]}},
        "remote": {"run": {"exit": remote_run["exit"], "stdout": remote_run["stdout"]},
                   "vm": {"exit": remote_vm["exit"], "stdout": remote_vm["stdout"]}},
        "local_ok": local_ok, "remote_ok": remote_ok,
        "verdict": "PASS" if local_ok and remote_ok else "FAIL",
    }


def check_perf():
    out = {}
    for backend in ("treewalk", "vm"):
        rec = run_process([str(PERF), "--backend", backend, "--warmup", "3", "--repeats", "15"],
                          cwd=str(ROOT), env=win_env(), timeout=60.0, stdin_null=True)
        raw = rec["stdout"]
        valid = True
        parsed = None
        try:
            parsed = json.loads(raw)
        except Exception as e:
            valid = False
            parsed = {"parse_error": repr(e)}
        ok = valid and parsed.get("result", "").strip() == EXPECT_PRIME
        runs = parsed.get("per_run_ms", []) if valid else []
        out[backend] = {
            "valid_json": valid,
            "result": parsed.get("result", "").strip() if valid else None,
            "algorithm": parsed.get("algorithm") if valid else None,
            "repeats": len(runs),
            "median_ms": round(statistics.median(runs), 6) if runs else None,
            "result_match_303": ok,
            "verdict": "PASS" if ok else "FAIL",
        }
    return {"id": "mynux_perf", "binary": str(PERF), "backends": out,
            "verdict": "PASS" if all(b["verdict"] == "PASS" for b in out.values()) else "FAIL"}


def main():
    v23 = check_v23()
    prime = check_prime()
    perf = check_perf()
    all_ok = v23["verdict"] == "PASS" and prime["verdict"] == "PASS" and perf["verdict"] == "PASS"
    report = {
        "final_incremental": True,
        "baseline_note": "mynux test 双端 81/0/0（见 retest-baseline.json）",
        "items": {"v23": v23, "prime": prime, "perf": perf},
        "verdict": "PASS" if all_ok else "FAIL",
    }
    write_json(RESULTS / "final-incremental.json", report)
    print("v23:", v23["verdict"], "| prime:", prime["verdict"], "| perf:", perf["verdict"])
    print("overall:", report["verdict"])


if __name__ == "__main__":
    main()
