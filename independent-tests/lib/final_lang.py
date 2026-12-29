# -*- coding: utf-8 -*-
"""
0.4.0 最终复测：语言程序三后端差分（run / vm / native），Windows + Kali 双端。
- 参考后端 = tree run；native 无论 JIT 还是回退解释器，退出码/stdout 必须与 run 一致。
- VM 子集缺口单列 SKIP（逐项说明），不隐藏为 PASS。
- 接入：旧 valid 232 + boundary 103 + 自建 perf 21 + redteam-040 lang 36 = 392。
原始记录落 results/final-040/raw/lang/，汇总 results/final-040/lang_diff.json。
"""
import json
from pathlib import Path

import final_common as FC
from common import (ROOT, CASES, run_process, ssh_run, remote_upload, remote_mkdir,
                    save_raw, write_json, normalize_for_cross, DEFAULT_TIMEOUT)
from perf_common import PERF_CASES, RT_CASES

FC.ensure_dirs()


def local_exec(backend: str, file: Path):
    return run_process([str(FC.WIN_MYNUX), backend, str(file)], cwd=str(ROOT),
                       env=FC.perf_win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def remote_exec(backend: str, remote_rel: str, workdir_rel: str):
    cmd = (f"cd {FC.REMOTE_INDEP}/{workdir_rel} && "
           f"{FC.REMOTE_MYNUX} {backend} {FC.REMOTE_INDEP}/{remote_rel}")
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def collect_cases():
    cases = []
    valid = json.loads((CASES / "lang" / "valid" / "manifest.json").read_text(encoding="utf-8"))
    for c in valid:
        cases.append({
            "id": c["id"], "group": "valid",
            "file": CASES / "lang" / "valid" / f"{c['id']}.mynux",
            "expect_exit": 0, "vm_compatible": c["vm_compatible"],
            "category": c.get("family", c.get("category", "regression")),
            "note": c.get("note", ""),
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
    remote_mkdir("final-work/lang")
    results = []

    for case in cases:
        f = case["file"]
        expect = case["expect_exit"]
        remote_rel = f"final-work/lang/{case['id']}.mynux"
        remote_upload(f, remote_rel)

        win = {b: local_exec(b, f) for b in ("run", "vm", "native")}
        kali = {b: remote_exec(b, remote_rel, "final-work/lang") for b in ("run", "native")}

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

        # Kali native 与 Kali run
        kr = kali["run"]
        nk = kali["native"]
        if kr["exit"] != expect:
            diffs.append(f"run(kali) 退出码 {kr['exit']} != 期望 {expect}")
        if nk["exit"] != kr["exit"]:
            diffs.append(f"native(kali) 退出码 {nk['exit']} != run {kr['exit']}")
        if nk["stdout"] != kr["stdout"]:
            diffs.append("native(kali) stdout 与 run 不一致")
        if kr["timed_out"]:
            diffs.append("kali run 超时")
        if nk["timed_out"]:
            diffs.append("kali native 超时")
        if kr["crashed"]:
            diffs.append("kali run 崩溃")
        if nk["crashed"]:
            diffs.append("kali native 崩溃")

        # vm 差分（仅 Windows；子集缺口单列 SKIP）
        vm_state = "skipped"
        vm = None
        skip_reason = ""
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
            skip_reason = "VM 子集外（闭包/import/外部命令等），VM 侧单列 SKIP"

        # 跨平台归一对照
        ref_n = normalize_for_cross(ref["stdout"], "windows")
        kr_n = normalize_for_cross(kr["stdout"], "linux")
        if ref_n != kr_n:
            diffs.append("run 跨平台 stdout 归一后不一致")
        nw_n = normalize_for_cross(nw["stdout"], "windows")
        nk_n = normalize_for_cross(nk["stdout"], "linux")
        if nw_n != nk_n:
            diffs.append("native 跨平台 stdout 归一后不一致")

        if diffs:
            verdict = "FAIL"
        elif not case["vm_compatible"]:
            verdict = "SKIP"
        else:
            verdict = "PASS"

        results.append({
            "id": case["id"], "group": case["group"], "category": case["category"],
            "note": case["note"], "expect_exit": expect,
            "vm_compatible": case["vm_compatible"],
            "win_run": ref, "win_vm": vm, "win_native": nw,
            "kali_run": kr, "kali_native": nk,
            "vm_state": vm_state, "skip_reason": skip_reason,
            "diffs": diffs, "verdict": verdict,
            "source_file": str(f.relative_to(ROOT)),
        })

    write_json(FC.RESULTS / "lang_diff.json", {"results": results})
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
    print("lang:", s)
    print("by group:", by)
    for r in res:
        if r["verdict"] == "FAIL":
            print("FAIL", r["id"], r["group"], r["diffs"])
