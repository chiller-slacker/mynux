# -*- coding: utf-8 -*-
"""
类①执行器：Linux 命令层 vs 参考 shell 差分。
- 本地：mynux.exe vs BusyBox ash（bin/posix/sh.exe）
- 远端 Kali：/home/kali/Mynux-Linux/mynux vs /usr/bin/dash
比较退出码与 stdout（exit_only 用例仅比退出码）；stderr 如实记录，契约允许诊断文案差异，
不作为硬失败。环境差异（HOME/路径文案）在报告中单列。
"""
import io
import json
import os
import subprocess
import sys
import tarfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, CASES, RESULTS, WIN_MYNUX, WIN_SH, win_env, run_process,
                    save_raw, write_json, ssh_run, REMOTE_RT, REMOTE_HOST, SSH_OPTS)  # noqa

SHELL_DIR = CASES / "shell"
TMP = RESULTS / "tmp-shell"


def local_run(case):
    cid = case["id"]
    d = TMP / cid
    dm = d / "m"
    ds = d / "s"
    dm.mkdir(parents=True, exist_ok=True)
    ds.mkdir(parents=True, exist_ok=True)
    m_file = SHELL_DIR / f"{cid}.mynux"
    s_file = SHELL_DIR / f"{cid}.sh"
    m = run_process([str(WIN_MYNUX), "run", str(m_file)], cwd=str(dm),
                    env=win_env(), timeout=15.0, stdin_null=True)
    r = run_process([str(WIN_SH), str(s_file)], cwd=str(ds),
                    env=win_env(), timeout=15.0, stdin_null=True)
    return m, r


def evaluate(case, m, r):
    diffs = []
    if m["exit"] != r["exit"]:
        diffs.append(f"退出码不一致 mynux={m['exit']} ref={r['exit']}")
    if case["mode"] == "exit_stdout":
        if m["stdout"] != r["stdout"]:
            diffs.append("stdout 不一致")
    if m["timed_out"]:
        diffs.append("mynux 超时")
    if r["timed_out"]:
        diffs.append("reference shell 超时")
    if m["crashed"]:
        diffs.append("mynux 崩溃")
    if case.get("env_diff"):
        verdict = "ENV"
    else:
        verdict = "FAIL" if diffs else "PASS"
    return verdict, diffs


def upload_remote():
    """打包上传 shell 用例与远端执行助手。"""
    ssh_run(f"mkdir -p {REMOTE_RT}/cases/shell {REMOTE_RT}/tmp")
    tar_path = RESULTS / "shell_cases.tar"
    with tarfile.open(tar_path, "w") as tar:
        for f in SHELL_DIR.iterdir():
            tar.add(str(f), arcname=f.name)
    subprocess.run(["scp"] + SSH_OPTS + [str(tar_path), f"{REMOTE_HOST}:{REMOTE_RT}/shell_cases.tar"],
                   capture_output=True, timeout=60)
    subprocess.run(["scp"] + SSH_OPTS + [str(Path(__file__).resolve().parent.parent / "remote_exec.py"),
                                         f"{REMOTE_HOST}:{REMOTE_RT}/remote_exec.py"],
                   capture_output=True, timeout=60)
    ssh_run(f"cd {REMOTE_RT} && tar xf shell_cases.tar -C cases/shell")


def remote_run():
    rec = ssh_run(f"python3 {REMOTE_RT}/remote_exec.py shell", timeout=120.0)
    if rec["exit"] != 0:
        raise RuntimeError(f"远端 shell 执行失败: {rec['stderr']}")
    return {x["id"]: x for x in json.loads(rec["stdout"])}


def run_all():
    mani = json.loads((SHELL_DIR / "manifest.json").read_text(encoding="utf-8"))
    upload_remote()
    remote = remote_run()

    results = []
    for case in mani:
        m, r = local_run(case)
        save_raw("shell", f"{case['id']}_mynux", "local", m)
        save_raw("shell", f"{case['id']}_ref", "local", r)
        verdict, diffs = evaluate(case, m, r)

        rem = remote.get(case["id"])
        rem_m = rem["mynux"] if rem else None
        rem_r = rem["ref"] if rem else None
        remote_verdict = "SKIP"
        remote_diffs = []
        if rem:
            remote_verdict, remote_diffs = evaluate(case, rem_m, rem_r)
            save_raw("shell", f"{case['id']}_mynux", "remote", rem_m)
            save_raw("shell", f"{case['id']}_ref", "remote", rem_r)

        results.append({
            "id": case["id"],
            "category": case["category"],
            "mode": case["mode"],
            "note": case.get("note", ""),
            "local": {
                "verdict": verdict, "diff": diffs,
                "mynux_exit": m["exit"], "ref_exit": r["exit"],
                "mynux_stdout": m["stdout"], "ref_stdout": r["stdout"],
                "myn_stderr": m["stderr"], "ref_stderr": r["stderr"],
                "timed_out": m["timed_out"] or r["timed_out"],
                "crashed": m["crashed"] or r["crashed"],
            },
            "remote": {
                "verdict": remote_verdict, "diff": remote_diffs,
                "mynux_exit": rem_m["exit"] if rem_m else None,
                "ref_exit": rem_r["exit"] if rem_r else None,
                "mynux_stdout": rem_m["stdout"] if rem_m else None,
                "ref_stdout": rem_r["stdout"] if rem_r else None,
                "myn_stderr": rem_m["stderr"] if rem_m else None,
                "ref_stderr": rem_r["stderr"] if rem_r else None,
            },
            "source_file": f"cases/shell/{case['id']}.mynux",
        })

    write_json(RESULTS / "retest-shell.json", {"results": results})
    return results


def summarize(results):
    import collections
    loc = collections.Counter(x["local"]["verdict"] for x in results)
    rem = collections.Counter(x["remote"]["verdict"] for x in results)
    return {"local": dict(loc), "remote": dict(rem)}


if __name__ == "__main__":
    res = run_all()
    print("shell:", summarize(res))
    for f in [x for x in res if x["local"]["verdict"] == "FAIL"][:30]:
        print("FAIL(local)", f["id"], f["category"], f["local"]["diff"])
    for f in [x for x in res if x["remote"]["verdict"] == "FAIL"][:30]:
        print("FAIL(remote)", f["id"], f["category"], f["remote"]["diff"])
