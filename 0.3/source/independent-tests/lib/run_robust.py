# -*- coding: utf-8 -*-
"""
类④执行器：畸形 / 健壮性 / GC 压力。
每条进程单独超时；记录原始 stdout/stderr/exit/崩溃/超时。
判定：
  expected=rejected    — 非零退出且未崩溃/未超时即 PASS（解析/读取层拒绝）
  expected=ok          — 退出 0 且未崩溃/未超时即 PASS
  expected=ok-or-rejected — 退出 0 或解析拒绝均可，不得崩溃/挂死
崩溃(段错误/访问冲突)、超时(挂死/无限递归未受控) 记 FAIL(HIGH)。
"""
import json
import shutil
from pathlib import Path

from common import (ROOT, CASES, RESULTS, WIN_MYNUX, win_env, run_process, ssh_run,
                    remote_upload, remote_mkdir, save_raw, write_json, normalize_for_cross,
                    ROBUST_TIMEOUT, REMOTE_MYNUX, REMOTE_INDEP)

ROBUST_DIR = CASES / "robust"


def _local(file: Path, workdir: Path):
    return run_process([str(WIN_MYNUX), "run", str(file)], cwd=str(workdir),
                       env=win_env(), timeout=ROBUST_TIMEOUT, stdin_null=True)


def _remote(rel: str, workdir_rel: str):
    cmd = f"cd {REMOTE_INDEP}/{workdir_rel} && {REMOTE_MYNUX} run {REMOTE_INDEP}/{rel}"
    return ssh_run(cmd, timeout=ROBUST_TIMEOUT)


def classify(case, rec):
    if rec["crashed"]:
        return "FAIL", "进程崩溃（段错误/访问冲突）"
    if rec["timed_out"]:
        return "FAIL", "进程超时（挂死/未受控无限递归）"
    exp = case["expected"]
    if exp == "rejected":
        if rec["exit"] is not None and rec["exit"] != 0:
            return "PASS", "解析/读取层拒绝"
        return "FAIL", "畸形输入未被拒绝，退出 0"
    if exp == "ok":
        if rec["exit"] == 0:
            return "PASS", "正常完成"
        return "FAIL", f"期望退出 0，实际 {rec['exit']}"
    # ok-or-rejected
    if rec["exit"] is None:
        return "FAIL", "进程未启动"
    return "PASS", "退出码可接受"


def run_all():
    cases = json.loads((ROBUST_DIR / "manifest.json").read_text(encoding="utf-8"))
    remote_mkdir("robust")
    results = []
    work = RESULTS / "raw" / "robust"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    for case in cases:
        f = ROBUST_DIR / f"{case['id']}.mynux"
        remote_rel = f"robust/{case['id']}.mynux"
        remote_upload(f, remote_rel)
        local_dir = work / case["id"]
        local_dir.mkdir(parents=True)
        local_rec = _local(f, local_dir)
        remote_rel_dir = f"work/robust/{case['id']}"
        remote_mkdir(remote_rel_dir)
        remote_rec = _remote(remote_rel, remote_rel_dir)

        save_raw("robust", f"{case['id']}_win", "win", local_rec)
        save_raw("robust", f"{case['id']}_kali", "kali", remote_rec)

        v_win, why_win = classify(case, local_rec)
        v_kali, why_kali = classify(case, remote_rec)

        results.append({
            "id": case["id"], "kind": case["kind"], "title": case["title"],
            "expected": case["expected"], "note": case["notes"],
            "win_exit": local_rec["exit"], "kali_exit": remote_rec["exit"],
            "win_stdout": local_rec["stdout"], "kali_stdout": remote_rec["stdout"],
            "win_stderr": local_rec["stderr"], "kali_stderr": remote_rec["stderr"],
            "win_timed_out": local_rec["timed_out"], "kali_timed_out": remote_rec["timed_out"],
            "win_crashed": local_rec["crashed"], "kali_crashed": remote_rec["crashed"],
            "win_verdict": v_win, "kali_verdict": v_kali,
            "win_reason": why_win, "kali_reason": why_kali,
            "win_duration_s": local_rec["duration_s"], "kali_duration_s": remote_rec["duration_s"],
            "source_file": str(f.relative_to(ROOT)),
        })

    write_json(RESULTS / "robust.json", {"results": results})
    return results


def summarize(results):
    s = {"win": {"PASS": 0, "FAIL": 0}, "kali": {"PASS": 0, "FAIL": 0}}
    for r in results:
        s["win"][r["win_verdict"]] += 1
        s["kali"][r["kali_verdict"]] += 1
    return s


if __name__ == "__main__":
    res = run_all()
    print("robust:", summarize(res))
    for r in res:
        if r["win_verdict"] == "FAIL" or r["kali_verdict"] == "FAIL":
            print("FAIL", r["id"], r["kind"], "win:", r["win_reason"], "kali:", r["kali_reason"])
