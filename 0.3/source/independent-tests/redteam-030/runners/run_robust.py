# -*- coding: utf-8 -*-
"""
类④执行器：恶意格式 / 健壮性用例。
判定：不得崩溃、不得死循环、退出码落在可控集合 {0,1,2,127}；记录 stdout/stderr/exit。
本地 tree 与远端 Kali tree 各跑一遍；VM 侧仅对 vm_compatible 子集抽样。
"""
import json
import subprocess
import sys
import tarfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, CASES, RESULTS, WIN_MYNUX, win_env, run_process,
                    save_raw, write_json, ssh_run, ROBUST_TIMEOUT,
                    REMOTE_RT, REMOTE_HOST, SSH_OPTS)  # noqa

ROB_DIR = CASES / "robust"


def upload_remote():
    ssh_run(f"mkdir -p {REMOTE_RT}/cases/robust {REMOTE_RT}/tmp")
    tar_path = RESULTS / "robust_cases.tar"
    with tarfile.open(tar_path, "w") as tar:
        for f in ROB_DIR.iterdir():
            tar.add(str(f), arcname=f.name)
    subprocess.run(["scp"] + SSH_OPTS + [str(tar_path), f"{REMOTE_HOST}:{REMOTE_RT}/robust_cases.tar"],
                   capture_output=True, timeout=60)
    subprocess.run(["scp"] + SSH_OPTS +
                   [str(Path(__file__).resolve().parent.parent / "remote_exec.py"),
                    f"{REMOTE_HOST}:{REMOTE_RT}/remote_exec.py"],
                   capture_output=True, timeout=60)
    ssh_run(f"cd {REMOTE_RT} && tar xf robust_cases.tar -C cases/robust")


def remote_run():
    rec = ssh_run(f"python3 {REMOTE_RT}/remote_exec.py robust", timeout=180.0)
    if rec["exit"] != 0:
        raise RuntimeError(f"远端 robust 执行失败: {rec['stderr']}")
    return {x["id"]: x["mynux"] for x in json.loads(rec["stdout"])}


def assess(case, rec):
    expect = set(case.get("expect_exit", [0, 1, 2, 127]))
    problems = []
    if rec["crashed"]:
        problems.append("进程崩溃")
    if rec["timed_out"]:
        problems.append("死循环/超时")
    if rec["exit"] not in expect:
        problems.append(f"退出码 {rec['exit']} 不在可控集合 {sorted(expect)}")
    return "FAIL" if problems else "PASS", problems


def run_all():
    mani = json.loads((ROB_DIR / "manifest.json").read_text(encoding="utf-8"))
    upload_remote()
    remote = remote_run()

    results = []
    for case in mani:
        f = ROB_DIR / f"{case['id']}.mynux"
        loc = run_process([str(WIN_MYNUX), "run", str(f)], cwd=str(ROOT),
                          env=win_env(), timeout=ROBUST_TIMEOUT, stdin_null=True)
        save_raw("robust", f"{case['id']}_local", "win", loc)
        loc_verdict, loc_problems = assess(case, loc)

        rem = remote.get(case["id"])
        if rem:
            save_raw("robust", f"{case['id']}_remote", "kali", rem)
        rem_verdict, rem_problems = ("SKIP", ["远端无记录"])
        if rem:
            rem_verdict, rem_problems = assess(case, rem)

        results.append({
            "id": case["id"],
            "category": case["category"],
            "note": case.get("note", ""),
            "binary": case.get("binary", False),
            "local": {"verdict": loc_verdict, "problems": loc_problems,
                      "exit": loc["exit"], "stdout": loc["stdout"][:300],
                      "stderr": loc["stderr"][:300], "timed_out": loc["timed_out"],
                      "crashed": loc["crashed"]},
            "remote": {"verdict": rem_verdict, "problems": rem_problems,
                       "exit": rem["exit"] if rem else None,
                       "stdout": (rem["stdout"][:300] if rem else None),
                       "stderr": (rem["stderr"][:300] if rem else None)},
            "source_file": f"cases/robust/{case['id']}.mynux",
        })

    write_json(RESULTS / "retest-robust.json", {"results": results})
    return results


def summarize(results):
    import collections
    loc = collections.Counter(x["local"]["verdict"] for x in results)
    rem = collections.Counter(x["remote"]["verdict"] for x in results)
    return {"local": dict(loc), "remote": dict(rem)}


if __name__ == "__main__":
    res = run_all()
    print("robust:", summarize(res))
    for f in [x for x in res if x["local"]["verdict"] == "FAIL"][:30]:
        print("FAIL(local)", f["id"], f["category"], f["local"]["problems"])
    for f in [x for x in res if x["remote"]["verdict"] == "FAIL"][:30]:
        print("FAIL(remote)", f["id"], f["category"], f["remote"]["problems"])
