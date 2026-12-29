# -*- coding: utf-8 -*-
"""
性能优化版复测：语言程序三后端差分（run tree-walk / vm / native JIT）。
- Windows：run / vm / native 三后端本地差分。
- Kali：run / native（经 BatchMode SSH），与 Windows 跨平台归一对照。
- 参考后端 = tree run；native 无论走 JIT 还是回退 tree，stdout/退出码都必须与 run 一致。
- 旧 valid/boundary 回归 + 新增 cases/perf/native 攻击用例。
原始记录落 results/perf-retest/raw/，汇总 results/perf-retest/lang_native_diff.json。
"""
import os
import json
import shutil
from pathlib import Path

# 必须在导入 common 前指定输出目录，隔离 ROUND1 / 旧 RETEST
os.environ["MYNUX_IT_OUT"] = str(
    Path(__file__).resolve().parent.parent / "results" / "perf-retest")

from common import (ROOT, CASES, RESULTS, run_process, ssh_run, remote_upload,
                    remote_mkdir, save_raw, write_json, normalize_for_cross,
                    DEFAULT_TIMEOUT)
from perf_common import (WIN_MYNUX, PERF_CASES, RT_CASES, perf_win_env, REMOTE_MYNUX,
                         REMOTE_INDEP)


def local_exec(backend: str, file: Path):
    return run_process([str(WIN_MYNUX), backend, str(file)], cwd=str(ROOT),
                       env=perf_win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def remote_exec(backend: str, remote_rel: str, workdir_rel: str):
    cmd = (f"cd {REMOTE_INDEP}/{workdir_rel} && "
           f"{REMOTE_MYNUX} {backend} {REMOTE_INDEP}/{remote_rel}")
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def collect_cases():
    cases = []
    valid = json.loads((CASES / "lang" / "valid" / "manifest.json").read_text(encoding="utf-8"))
    for c in valid:
        cases.append({
            "id": c["id"], "group": "valid",
            "file": CASES / "lang" / "valid" / f"{c['id']}.mynux",
            "expect_exit": 0, "vm_compatible": c["vm_compatible"],
            "category": "regression", "note": "",
        })
    boundary = json.loads((CASES / "lang" / "boundary" / "manifest.json").read_text(encoding="utf-8"))
    for c in boundary:
        cases.append({
            "id": c["id"], "group": "boundary",
            "file": CASES / "lang" / "boundary" / f"{c['id']}.mynux",
            "expect_exit": c.get("expect_exit", 0),
            "vm_compatible": c.get("vm_compatible", True),
            "category": c.get("category", "boundary"), "note": c.get("note", ""),
        })
    perf = json.loads((PERF_CASES / "native" / "manifest.json").read_text(encoding="utf-8"))
    for c in perf:
        cases.append({
            "id": c["id"], "group": "perf",
            "file": PERF_CASES / "native" / f"{c['id']}.mynux",
            "expect_exit": 0, "vm_compatible": c.get("vm_compatible", True),
            "category": c["category"], "note": c.get("note", ""),
        })
    rt = json.loads((RT_CASES / "lang" / "manifest.json").read_text(encoding="utf-8"))
    for c in rt:
        cases.append({
            "id": c["id"], "group": "rt",
            "file": RT_CASES / "lang" / f"{c['id']}.mynux",
            "expect_exit": c.get("expect_exit", 0),
            "vm_compatible": c.get("vm_compatible", True),
            "category": c.get("group", "rt"), "note": c.get("note", ""),
        })
    return cases


def run_all():
    cases = collect_cases()
    remote_mkdir("perf-work/lang")
    results = []

    for case in cases:
        f = case["file"]
        expect = case["expect_exit"]
        remote_rel = f"perf-work/lang/{case['id']}.mynux"
        remote_upload(f, remote_rel)

        # Windows 三后端
        win = {b: local_exec(b, f) for b in ("run", "vm", "native")}
        # Kali run / native
        kali = {b: remote_exec(b, remote_rel, "perf-work/lang") for b in ("run", "native")}

        for b, rec in win.items():
            save_raw("lang", f"{case['id']}_win_{b}", "win", rec)
        for b, rec in kali.items():
            save_raw("lang", f"{case['id']}_kali_{b}", "kali", rec)

        ref = win["run"]
        diffs = []

        if ref["exit"] != expect:
            diffs.append(f"run(win) 退出码 {ref['exit']} != 期望 {expect}")
        if ref["timed_out"]:
            diffs.append("win run 超时")
        if ref["crashed"]:
            diffs.append("win run 崩溃")

        # native 与 tree run 一致性（win）
        nw = win["native"]
        if nw["exit"] != ref["exit"]:
            diffs.append(f"native(win) 退出码 {nw['exit']} != run {ref['exit']}")
        if nw["stdout"] != ref["stdout"]:
            diffs.append("native(win) stdout 与 run 不一致")
        if nw["timed_out"]:
            diffs.append("win native 超时")
        if nw["crashed"]:
            diffs.append("win native 崩溃")

        # Kali native 与 Kali run 一致性
        kr = kali["run"]
        nk = kali["native"]
        if kr["exit"] != expect:
            diffs.append(f"run(kali) 退出码 {kr['exit']} != 期望 {expect}")
        if nk["exit"] != kr["exit"]:
            diffs.append(f"native(kali) 退出码 {nk['exit']} != run {kr['exit']}")
        if nk["stdout"] != kr["stdout"]:
            diffs.append("native(kali) stdout 与 run 不一致")
        if nk["timed_out"]:
            diffs.append("kali native 超时")
        if nk["crashed"]:
            diffs.append("kali native 崩溃")

        # vm 差分（仅 Windows；VM 子集缺口单列 SKIP）
        vm_state = "skipped"
        if case["vm_compatible"]:
            vm = win["vm"]
            vm_state = "ran"
            if vm["exit"] != expect:
                diffs.append(f"vm(win) 退出码 {vm['exit']} != 期望 {expect}")
            if vm["stdout"] != ref["stdout"]:
                diffs.append("vm(win) stdout 与 run 不一致")
            if vm["timed_out"]:
                diffs.append("win vm 超时")
            if vm["crashed"]:
                diffs.append("win vm 崩溃")
        else:
            vm = None

        # 跨平台归一对照
        ref_n = normalize_for_cross(ref["stdout"], "windows")
        kr_n = normalize_for_cross(kr["stdout"], "linux")
        if ref_n != kr_n:
            diffs.append("run 跨平台 stdout 归一后不一致")
        nw_n = normalize_for_cross(nw["stdout"], "windows")
        nk_n = normalize_for_cross(nk["stdout"], "linux")
        if nw_n != nk_n:
            diffs.append("native 跨平台 stdout 归一后不一致")

        verdict = "FAIL" if diffs else ("SKIP" if not case["vm_compatible"] else "PASS")
        results.append({
            "id": case["id"], "group": case["group"], "category": case["category"],
            "note": case["note"], "expect_exit": expect,
            "vm_compatible": case["vm_compatible"],
            "win_run": {"exit": ref["exit"], "stdout": ref["stdout"], "stderr": ref["stderr"],
                        "timed_out": ref["timed_out"], "crashed": ref["crashed"],
                        "duration_s": ref["duration_s"]},
            "win_vm": ({"exit": vm["exit"], "stdout": vm["stdout"], "stderr": vm["stderr"],
                        "timed_out": vm["timed_out"], "crashed": vm["crashed"],
                        "duration_s": vm["duration_s"]} if vm else None),
            "win_native": {"exit": nw["exit"], "stdout": nw["stdout"], "stderr": nw["stderr"],
                           "timed_out": nw["timed_out"], "crashed": nw["crashed"],
                           "duration_s": nw["duration_s"]},
            "kali_run": {"exit": kr["exit"], "stdout": kr["stdout"], "stderr": kr["stderr"],
                        "timed_out": kr["timed_out"], "crashed": kr["crashed"],
                        "duration_s": kr["duration_s"]},
            "kali_native": {"exit": nk["exit"], "stdout": nk["stdout"], "stderr": nk["stderr"],
                           "timed_out": nk["timed_out"], "crashed": nk["crashed"],
                           "duration_s": nk["duration_s"]},
            "vm_state": vm_state, "diffs": diffs, "verdict": verdict,
            "source_file": str(f.relative_to(ROOT)),
        })

    write_json(RESULTS / "lang_native_diff.json", {"results": results})
    return results


def summarize(results):
    s = {"PASS": 0, "FAIL": 0, "SKIP": 0}
    by_group = {}
    for r in results:
        s[r["verdict"]] += 1
        g = r["group"]
        by_group.setdefault(g, {"PASS": 0, "FAIL": 0, "SKIP": 0})
        by_group[g][r["verdict"]] += 1
    return s, by_group


if __name__ == "__main__":
    res = run_all()
    s, by = summarize(res)
    print("perf lang:", s)
    print("by group:", by)
    for r in res:
        if r["verdict"] == "FAIL":
            print("FAIL", r["id"], r["group"], r["diffs"])
