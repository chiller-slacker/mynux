# -*- coding: utf-8 -*-
"""
ROUND2 专项核验（81 版）：
- v23 显式类型用户函数裸参数解析（tree / VM）
- prime π(2000) 双后端均 303（本地 + Kali，CLI run / vm）
- mynux-perf 双后端输出合法 JSON，result 含 303（本地 + Kali）
- High FD 专项：b_rec_02 / rob_rec_300 在 Kali ulimit -n 1024 不再 EMFILE

原始记录写入 results/retest/raw/special/，汇总 results/retest/special.json。
"""
import json
import subprocess
from pathlib import Path

from common import (ROOT, INDEP, REMOTE_HOST, REMOTE_MYNUX, REMOTE_INDEP,
                    WIN_MYNUX, win_env, run_process, ssh_run, save_raw, write_json,
                    RESULTS, DEFAULT_TIMEOUT)

BENCH_ROOT = ROOT / "benchmarks" / "performance" / "algo" / "prime.mynux"
V23 = ROOT / "tests" / "vm" / "v23_typed_bare_ident_resolve.mynux"

REMOTE_BENCH = "/home/kali/Mynux-Linux/benchmarks/performance/algo/prime.mynux"
REMOTE_V23 = "/home/kali/Mynux-Linux/tests/vm/v23_typed_bare_ident_resolve.mynux"
REMOTE_PERF = "/home/kali/Mynux-Linux/target/release/mynux-perf"
LOCAL_PERF = ROOT / "target" / "release" / "mynux-perf.exe"

FD_CASES = ["b_rec_02", "rob_rec_300"]
FD_DIR = INDEP / "cases" / "robust"  # rob_rec_300 在此；b_rec_02 在 boundary


def local_run(mode, file: Path):
    return run_process([str(WIN_MYNUX), mode, str(file)], cwd=str(ROOT),
                       env=win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def remote_mynux(mode, remote_path: str):
    return ssh_run(f"{REMOTE_MYNUX} {mode} {remote_path}", timeout=DEFAULT_TIMEOUT)


def check_perf(backend, remote=False):
    if remote:
        rec = ssh_run(f"{REMOTE_PERF} --backend {backend} --repeats 3 --warmup 1",
                      timeout=DEFAULT_TIMEOUT)
    else:
        rec = run_process([str(LOCAL_PERF), "--backend", backend,
                           "--repeats", "3", "--warmup", "1"],
                          cwd=str(ROOT), timeout=DEFAULT_TIMEOUT, stdin_null=True)
    parsed = None
    json_ok = False
    result_ok = False
    try:
        parsed = json.loads(rec["stdout"])
        json_ok = True
        result_ok = "303" in str(parsed.get("result", ""))
    except Exception as e:  # noqa: BLE001
        rec["stdout"] = rec["stdout"]
        parsed = {"parse_error": repr(e)}
    verdict = "PASS" if (json_ok and result_ok and rec["exit"] == 0) else "FAIL"
    return {
        "id": f"perf-{backend}-{'kali' if remote else 'win'}",
        "kind": "perf-json",
        "backend": backend,
        "platform": "kali" if remote else "win",
        "exit": rec["exit"],
        "json_valid": json_ok,
        "result_ok": result_ok,
        "stdout": rec["stdout"],
        "stderr": rec["stderr"],
        "parsed": parsed,
        "verdict": verdict,
        "timed_out": rec["timed_out"],
        "crashed": rec["crashed"],
    }


def check_case(cid, file: Path, mode, side, expect_tokens, remote=False):
    if remote:
        rec = remote_mynux(mode, str(file))
    else:
        rec = local_run(mode, file)
    out = rec["stdout"]
    tokens_ok = all(t in out for t in expect_tokens)
    no_emfile = "os error 24" not in rec["stderr"] and "Too many open files" not in rec["stderr"]
    verdict = "PASS" if (rec["exit"] == 0 and tokens_ok and no_emfile
                         and not rec["timed_out"] and not rec["crashed"]) else "FAIL"
    return {
        "id": cid, "side": side, "mode": mode,
        "exit": rec["exit"], "stdout": out, "stderr": rec["stderr"],
        "tokens_ok": tokens_ok, "no_emfile": no_emfile,
        "verdict": verdict, "timed_out": rec["timed_out"], "crashed": rec["crashed"],
    }


def main():
    results = []

    # v23：本地 run / vm（远端 v23 已含在 81 基线内）
    # 实际输出：add(a,b)=30，裸标识符按名回显；run 与 VM 须一致、退出 0。
    for mode in ("run", "vm"):
        results.append(check_case("v23-" + mode, V23, mode, "win", ["30", "a", "x"]))

    # prime：本地 + Kali，run / vm，期望 primes: 303
    for mode in ("run", "vm"):
        results.append(check_case("prime-" + mode, BENCH_ROOT, mode, "win", ["303"]))
        results.append(check_case("prime-kali-" + mode, REMOTE_BENCH, mode, "kali", ["303"], remote=True))

    # mynux-perf JSON：本地 + Kali，双后端
    for backend in ("vm", "treewalk"):
        results.append(check_perf(backend, remote=False))
        results.append(check_perf(backend, remote=True))

    # High FD 专项：Kali 上 b_rec_02 / rob_rec_300，不得 EMFILE
    fd_files = {
        "b_rec_02": INDEP / "cases" / "lang" / "boundary" / "b_rec_02.mynux",
        "rob_rec_300": INDEP / "cases" / "robust" / "rob_rec_300.mynux",
    }
    for cid, f in fd_files.items():
        # 上传到远端 scratch 后执行
        from common import remote_upload, remote_mkdir
        remote_mkdir(f"special/{cid}")
        remote_upload(f, f"special/{cid}/{cid}.mynux")
        rec = ssh_run(f"cd {REMOTE_INDEP}/special/{cid} && {REMOTE_MYNUX} run {REMOTE_INDEP}/special/{cid}/{cid}.mynux",
                      timeout=DEFAULT_TIMEOUT)
        no_emfile = "os error 24" not in rec["stderr"] and "Too many open files" not in rec["stderr"]
        verdict = "PASS" if (rec["exit"] == 0 and no_emfile and not rec["timed_out"] and not rec["crashed"]) else "FAIL"
        results.append({
            "id": f"fd-{cid}", "side": "kali", "mode": "run", "exit": rec["exit"],
            "stdout": rec["stdout"], "stderr": rec["stderr"], "no_emfile": no_emfile,
            "verdict": verdict, "timed_out": rec["timed_out"], "crashed": rec["crashed"],
        })

    write_json(RESULTS / "special.json", {"results": results})
    for r in results:
        side = r.get("side", r.get("platform", "?"))
        save_raw("special", r["id"], side, {"exit": r["exit"], "stdout": r["stdout"],
                                             "stderr": r["stderr"],
                                             "timed_out": r["timed_out"],
                                             "crashed": r["crashed"]})
    fails = [r for r in results if r["verdict"] == "FAIL"]
    print("special total:", len(results), "FAIL:", len(fails))
    for r in fails:
        print("FAIL", r["id"], r.get("backend", ""), r["stderr"][:120])


if __name__ == "__main__":
    main()
