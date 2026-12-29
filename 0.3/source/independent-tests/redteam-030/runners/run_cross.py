# -*- coding: utf-8 -*-
"""
类③执行器：同一批可移植用例，Windows mynux vs Kali mynux（ssh BatchMode）。
比较规范化后的 stdout 与退出码；HOME/cwd 等路径差异在规范化层处理。
"""
import json
import subprocess
import sys
import tarfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, CASES, RESULTS, WIN_MYNUX, win_env, run_process,
                    save_raw, write_json, ssh_run, normalize_for_cross,
                    REMOTE_RT, REMOTE_HOST, SSH_OPTS)  # noqa

CROSS_DIR = CASES / "cross"


def upload_remote():
    ssh_run(f"mkdir -p {REMOTE_RT}/cases/cross {REMOTE_RT}/tmp")
    tar_path = RESULTS / "cross_cases.tar"
    with tarfile.open(tar_path, "w") as tar:
        for f in CROSS_DIR.iterdir():
            tar.add(str(f), arcname=f.name)
    subprocess.run(["scp"] + SSH_OPTS + [str(tar_path), f"{REMOTE_HOST}:{REMOTE_RT}/cross_cases.tar"],
                   capture_output=True, timeout=60)
    subprocess.run(["scp"] + SSH_OPTS +
                   [str(Path(__file__).resolve().parent.parent / "remote_exec.py"),
                    f"{REMOTE_HOST}:{REMOTE_RT}/remote_exec.py"],
                   capture_output=True, timeout=60)
    ssh_run(f"cd {REMOTE_RT} && tar xf cross_cases.tar -C cases/cross")


def remote_run():
    rec = ssh_run(f"python3 {REMOTE_RT}/remote_exec.py cross", timeout=120.0)
    if rec["exit"] != 0:
        raise RuntimeError(f"远端 cross 执行失败: {rec['stderr']}")
    return {x["id"]: x["mynux"] for x in json.loads(rec["stdout"])}


def run_all():
    mani = json.loads((CROSS_DIR / "manifest.json").read_text(encoding="utf-8"))
    upload_remote()
    remote = remote_run()

    results = []
    for case in mani:
        f = CROSS_DIR / f"{case['id']}.mynux"
        loc = run_process([str(WIN_MYNUX), "run", str(f)], cwd=str(ROOT),
                          env=win_env(), timeout=15.0, stdin_null=True)
        save_raw("cross", f"{case['id']}_local", "win", loc)
        rem = remote.get(case["id"])
        if rem:
            save_raw("cross", f"{case['id']}_remote", "kali", rem)

        diffs = []
        if loc["exit"] != (rem["exit"] if rem else None):
            diffs.append(f"退出码不一致 win={loc['exit']} kali={rem['exit'] if rem else None}")
        loc_norm = normalize_for_cross(loc["stdout"], "windows")
        rem_norm = normalize_for_cross(rem["stdout"], "linux") if rem else None
        if loc_norm != rem_norm:
            diffs.append("规范化 stdout 不一致")
        if loc["timed_out"] or (rem and rem["timed_out"]):
            diffs.append("超时")
        if loc["crashed"] or (rem and rem["crashed"]):
            diffs.append("崩溃")
        verdict = "FAIL" if diffs else "PASS"

        results.append({
            "id": case["id"],
            "family": case["family"],
            "origin": case.get("origin", ""),
            "verdict": verdict,
            "diff": diffs,
            "win_exit": loc["exit"],
            "kali_exit": rem["exit"] if rem else None,
            "win_stdout": loc["stdout"],
            "kali_stdout": rem["stdout"] if rem else None,
            "win_stderr": loc["stderr"],
            "kali_stderr": rem["stderr"] if rem else None,
            "timed_out": loc["timed_out"] or (rem["timed_out"] if rem else False),
            "crashed": loc["crashed"] or (rem["crashed"] if rem else False),
            "source_file": f"cases/cross/{case['id']}.mynux",
        })

    write_json(RESULTS / "retest-cross.json", {"results": results})
    return results


def summarize(results):
    import collections
    return dict(collections.Counter(x["verdict"] for x in results))


if __name__ == "__main__":
    res = run_all()
    print("cross:", summarize(res))
    for f in [x for x in res if x["verdict"] == "FAIL"][:30]:
        print("FAIL", f["id"], f["family"], f["diff"])
