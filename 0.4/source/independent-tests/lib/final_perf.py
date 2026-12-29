# -*- coding: utf-8 -*-
"""
0.4.0 最终复测：性能驱动冒烟 + native 机器码证据，Windows + Kali 双端。
- mynux-perf 三后端 treewalk/vm/native × limit 2000/10000；
  校验 JSON 合法、ok=true、checksum==expected_total、result==已知 π(N)。
- debug mynux-native-run 采集 per-function code_bytes/relocs/addr（真实机器码证据）。
汇总 perf_driver.json；证据副本落 raw/native-evidence/。
"""
import json
import statistics
import shutil
import subprocess
from pathlib import Path

import final_common as FC
from common import (run_process, ssh_run, write_json, save_raw, REMOTE_INDEP,
                    REMOTE_HOST, SSH_OPTS)

FC.ensure_dirs()

KNOWN_PI = {2000: 303, 10000: 1229}
BACKENDS = ("treewalk", "vm", "native")
LIMITS = (2000, 10000)


def perf_one(exe: str, backend: str, limit: int, remote: bool):
    argv = [exe, "--backend", backend, "--warmup", "3", "--repeats", "15", "--limit", str(limit)]
    if remote:
        rec = ssh_run(" ".join(argv), timeout=120.0)
    else:
        rec = run_process(argv, cwd=str(FC.ROOT), env=FC.perf_win_env(),
                          timeout=120.0, stdin_null=True)
    parsed = None
    valid = True
    try:
        parsed = json.loads(rec["stdout"])
    except Exception as e:
        valid = False
        parsed = {"parse_error": repr(e)}
    runs = parsed.get("per_run_ms", []) if valid else []
    ok_flag = parsed.get("ok") if valid else None
    checksum = parsed.get("checksum") if valid else None
    expected_total = parsed.get("expected_total") if valid else None
    result = parsed.get("result") if valid else None
    expected_pi = KNOWN_PI[limit]

    checks = {
        "valid_json": valid,
        "ok_true": ok_flag is True,
        "checksum_match": checksum == expected_total,
        "result_known_pi": result == expected_pi,
    }
    passed = all(checks.values()) and not rec["timed_out"] and not rec["crashed"]
    return {
        "backend": backend, "limit": limit, "result": result,
        "expected_pi": expected_pi, "ok": ok_flag,
        "checksum": checksum, "expected_total": expected_total,
        "samples": len(runs),
        "median_ms": round(statistics.median(runs), 6) if runs else None,
        "p95_ms": round(sorted(runs)[int(len(runs) * 0.95) - 1], 6) if runs else None,
        "checks": checks, "passed": passed,
        "exit": rec["exit"], "timed_out": rec["timed_out"], "crashed": rec["crashed"],
        "stdout": rec["stdout"], "stderr": rec["stderr"],
    }


def collect_native_evidence():
    """运行 debug native-run，回收两份 primes 证据 JSON 与 summary。"""
    ev_dir = FC.RESULTS / "raw" / "native-evidence"
    if ev_dir.exists():
        shutil.rmtree(ev_dir)
    ev_dir.mkdir(parents=True)

    # Windows
    win = run_process([str(FC.WIN_NATIVE_RUN)], cwd=str(FC.ROOT), env=FC.perf_win_env(),
                      timeout=120.0, stdin_null=True)
    save_raw("native-evidence", "win_native_run", "win", win)
    win_src = FC.ROOT / ".work" / "native"
    win_out = ev_dir / "win"
    win_out.mkdir(parents=True, exist_ok=True)
    copied = []
    for j in win_src.glob("primes_*.json"):
        shutil.copy2(j, win_out / j.name)
        copied.append(j.name)
    summary = win_src / "summary.md"
    if summary.exists():
        shutil.copy2(summary, win_out / "summary.md")

    # Kali
    k = ssh_run(f"{FC.REMOTE_NATIVE_RUN}", timeout=120.0)
    save_raw("native-evidence", "kali_native_run", "kali", k)
    kali_out = ev_dir / "kali"
    kali_out.mkdir(parents=True, exist_ok=True)
    remote_native = "/home/kali/Mynux-Linux/.work/native"
    kali_copied = []
    for name in ("primes_2000_(PRIME_SRC).json", "primes_10000_(prime.mynux).json", "summary.md"):
        remote_f = f"{REMOTE_HOST}:{remote_native}/{name}"
        local_f = str(kali_out / name)
        r = subprocess.run(["scp"] + SSH_OPTS + [remote_f, local_f],
                           capture_output=True, text=True, timeout=30)
        if r.returncode == 0:
            kali_copied.append(name)
    return {"win_exit": win["exit"], "win_evidence": copied,
            "kali_exit": k["exit"], "kali_evidence": kali_copied,
            "kali_stdout": k["stdout"], "kali_stderr": k["stderr"]}


def run_all():
    local, remote = {}, {}
    for limit in LIMITS:
        local[limit] = {b: perf_one(str(FC.WIN_PERF_BIN), b, limit, remote=False) for b in BACKENDS}
        remote[limit] = {b: perf_one(FC.REMOTE_PERF_BIN, b, limit, remote=True) for b in BACKENDS}
    evidence = collect_native_evidence()
    out = {"local": local, "remote": remote, "native_evidence": evidence}
    write_json(FC.RESULTS / "perf_driver.json", out)
    return out


if __name__ == "__main__":
    out = run_all()
    for plat, pe in (("win", out["local"]), ("kali", out["remote"])):
        for limit, be in pe.items():
            for b, v in be.items():
                print(plat, limit, b, "passed=", v["passed"], "median=", v["median_ms"],
                      "result=", v["result"], "checks=", v["checks"])
