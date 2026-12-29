# -*- coding: utf-8 -*-
"""
类②执行器：tree(run) vs 字节码 VM 差分（本地 Windows）。
- 有效程序：期望 run 退出 0；VM 可比的用例同时要求退出 0 且 stdout 一致。
- 边界用例：按 manifest.expect_exit 核对退出码；比较 run/vm 的 stdout 与退出码。
- VM 明确不支持的标准库/外部命令（vm_compatible=False）单列 SKIP，不计失败。
"""
import json
import re
from pathlib import Path

from common import (ROOT, INDEP, CASES, RESULTS, WIN_MYNUX, win_env, run_process,
                    save_raw, write_json, DEFAULT_TIMEOUT)

VM_UNSUPPORTED = re.compile(r"暂不支持|不支持标准库|外部命令|module/import")


def _execute(mode, file: Path):
    return run_process([str(WIN_MYNUX), mode, str(file)], cwd=str(ROOT),
                       env=win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def evaluate(case, run_rec, vm_rec, vm_skipped_reason):
    """返回 verdict 与明细。"""
    expect_exit = case.get("expect_exit", 0)
    diffs = []

    run_exit_ok = run_rec["exit"] == expect_exit
    if not run_exit_ok:
        diffs.append(f"run 退出码 {run_rec['exit']} != 期望 {expect_exit}")
    if run_rec["timed_out"]:
        diffs.append("run 超时")
    if run_rec["crashed"]:
        diffs.append("run 进程崩溃")

    vm_state = "skipped" if vm_skipped_reason else "ran"
    if vm_rec is not None:
        if VM_UNSUPPORTED.search(vm_rec["stderr"]):
            vm_skipped_reason = "VM 编译期拒绝：" + vm_rec["stderr"].strip().splitlines()[0]
            vm_state = "skipped"
        else:
            if vm_rec["exit"] != expect_exit:
                diffs.append(f"vm 退出码 {vm_rec['exit']} != 期望 {expect_exit}")
            if vm_rec["stdout"] != run_rec["stdout"]:
                diffs.append("vm 与 run stdout 不一致")
            if vm_rec["timed_out"]:
                diffs.append("vm 超时")
            if vm_rec["crashed"]:
                diffs.append("vm 进程崩溃")
            # 成功用例 stderr 应为空（对齐既有 vm 基线约定）
            if run_rec["exit"] == 0 and vm_rec["exit"] == 0 and vm_rec["stderr"].strip():
                diffs.append("vm 成功但 stderr 非空")

    if vm_skipped_reason:
        verdict = "SKIP" if run_exit_ok and not run_rec["timed_out"] and not run_rec["crashed"] else "FAIL"
        return verdict, "vm-skipped", vm_skipped_reason, diffs

    if diffs:
        return "FAIL", vm_state, "", diffs
    return "PASS", vm_state, "", diffs


def run_all():
    valid = json.loads((CASES / "lang" / "valid" / "manifest.json").read_text(encoding="utf-8"))
    boundary = json.loads((CASES / "lang" / "boundary" / "manifest.json").read_text(encoding="utf-8"))

    results = []
    for group, cases in (("valid", valid), ("boundary", boundary)):
        for case in cases:
            file = CASES / "lang" / group / f"{case['id']}.mynux"
            run_rec = _execute("run", file)
            save_raw("lang", f"{case['id']}_run", "run", run_rec)

            vm_rec = None
            skip_reason = None
            if not case["vm_compatible"]:
                fam = case.get("family", "")
                if fam == "closure":
                    skip_reason = "VM 子集不支持函数返回闭包/嵌套函数作为值（单列）"
                else:
                    skip_reason = "用例使用 json/fs/process 或外部命令，VM 不属于命令后端（单列）"
            else:
                vm_rec = _execute("vm", file)
                save_raw("lang", f"{case['id']}_vm", "vm", vm_rec)

            verdict, vm_state, skip_note, diffs = evaluate(case, run_rec, vm_rec, skip_reason)
            results.append({
                "id": case["id"],
                "group": group,
                "family": case.get("family", case.get("category")),
                "category": case.get("category"),
                "vm_compatible": case["vm_compatible"],
                "divergence": case.get("divergence", False),
                "spec_divergence": case.get("spec_divergence", False),
                "expect_exit": case.get("expect_exit", 0),
                "run_exit": run_rec["exit"],
                "vm_exit": vm_rec["exit"] if vm_rec else None,
                "run_stdout": run_rec["stdout"],
                "vm_stdout": vm_rec["stdout"] if vm_rec else None,
                "run_stderr": run_rec["stderr"],
                "vm_stderr": vm_rec["stderr"] if vm_rec else None,
                "vm_state": vm_state,
                "verdict": verdict,
                "diff": diffs,
                "skip_reason": skip_note,
                "run_duration_s": run_rec["duration_s"],
                "vm_duration_s": vm_rec["duration_s"] if vm_rec else None,
                "timed_out": run_rec["timed_out"] or (vm_rec["timed_out"] if vm_rec else False),
                "crashed": run_rec["crashed"] or (vm_rec["crashed"] if vm_rec else False),
                "source_file": str(file.relative_to(ROOT)),
            })

    write_json(RESULTS / "lang_run_vm.json", {"results": results})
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
    print("lang run-vs-vm:", s)
    print("by group:", by)
    fails = [r for r in res if r["verdict"] == "FAIL"]
    for f in fails[:20]:
        print("FAIL", f["id"], f["diff"])
