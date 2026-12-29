# -*- coding: utf-8 -*-
"""
0.4.0 最终复测：examples 示例回归，Windows + Kali 双端，run/vm/native 三后端。
- run 为基线；native 必须与 run 退出码/stdout 一致（Unsupported 回退 tree）。
- VM 拒绝 module/import/外部命令/管道/重定向的用例，VM 侧单列 SKIP，不隐藏为 PASS。
原始记录落 results/final-040/raw/examples/，汇总 examples.json。
"""
import re
import json
from pathlib import Path

import final_common as FC
from common import (ROOT, REMOTE_ROOT, run_process, ssh_run, remote_upload,
                    remote_mkdir, save_raw, write_json, normalize_for_cross,
                    DEFAULT_TIMEOUT)

FC.ensure_dirs()

EX_DIR = ROOT / "examples"
VM_UNSUPPORTED = re.compile(r"暂不支持|不支持标准库|外部命令|module/import|管道|重定向")

# 输出内嵌 OS locale 报错文本或 ls -la 所有者/日期等环境相关字段，跨平台 stdout 不可逐字比较；
# 仍校验双端 native 与 run 的后端一致性，跨平台文本差异单列 SKIP。
ENV_DEPENDENT = {"errors", "pipe"}


def local_exec(backend: str, file: Path):
    return run_process([str(FC.WIN_MYNUX), backend, str(file)], cwd=str(ROOT),
                       env=FC.perf_win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def remote_exec(backend: str, remote_rel: str, workdir_rel: str):
    # 示例依赖仓库根相对路径（crates/、examples/），远端 cwd 必须是仓库根。
    cmd = (f"cd {REMOTE_ROOT} && "
           f"{FC.REMOTE_MYNUX} {backend} {FC.REMOTE_INDEP}/{remote_rel}")
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def run_all():
    files = sorted(EX_DIR.glob("*.mynux"))
    remote_mkdir("final-work/examples")
    results = []

    for f in files:
        remote_rel = f"final-work/examples/{f.name}"
        remote_upload(f, remote_rel)

        win = {b: local_exec(b, f) for b in ("run", "vm", "native")}
        kali = {b: remote_exec(b, remote_rel, "final-work/examples") for b in ("run", "native")}

        for b, rec in win.items():
            save_raw("examples", f"{f.stem}_win_{b}", "win", rec)
        for b, rec in kali.items():
            save_raw("examples", f"{f.stem}_kali_{b}", "kali", rec)

        ref = win["run"]
        diffs = []
        if ref["exit"] != 0:
            diffs.append(f"run(win) 退出码 {ref['exit']} != 0")
        if ref["timed_out"]:
            diffs.append("win run 超时")
        if ref["crashed"]:
            diffs.append("win run 崩溃")

        nw = win["native"]
        if nw["exit"] != ref["exit"]:
            diffs.append(f"native(win) 退出码 {nw['exit']} != run {ref['exit']}")
        if nw["stdout"] != ref["stdout"]:
            diffs.append("native(win) stdout 与 run 不一致")
        if nw["timed_out"]:
            diffs.append("win native 超时")
        if nw["crashed"]:
            diffs.append("win native 崩溃")

        kr, nk = kali["run"], kali["native"]
        if kr["exit"] != 0:
            diffs.append(f"run(kali) 退出码 {kr['exit']} != 0")
        if nk["exit"] != kr["exit"]:
            diffs.append(f"native(kali) 退出码 {nk['exit']} != run {kr['exit']}")
        if nk["stdout"] != kr["stdout"]:
            diffs.append("native(kali) stdout 与 run 不一致")
        if kr["timed_out"] or nk["timed_out"]:
            diffs.append("kali 超时")
        if kr["crashed"] or nk["crashed"]:
            diffs.append("kali 崩溃")

        # VM 侧判定
        vm = win["vm"]
        vm_skip = ""
        if VM_UNSUPPORTED.search(vm["stderr"]):
            vm_skip = "VM 子集外（module/import/外部命令/管道/重定向），VM 侧 SKIP"
        else:
            if vm["exit"] != ref["exit"]:
                diffs.append(f"vm(win) 退出码 {vm['exit']} != run {ref['exit']}")
            if vm["stdout"] != ref["stdout"]:
                diffs.append("vm(win) stdout 与 run 不一致")
            if vm["timed_out"]:
                diffs.append("win vm 超时")
            if vm["crashed"]:
                diffs.append("win vm 崩溃")

        # 跨平台归一（环境相关示例跳过逐字比对，仅保留后端一致性校验）
        cross_diffs = []
        if f.stem not in ENV_DEPENDENT:
            if normalize_for_cross(ref["stdout"], "windows") != normalize_for_cross(kr["stdout"], "linux"):
                cross_diffs.append("run 跨平台 stdout 归一后不一致")
            if normalize_for_cross(nw["stdout"], "windows") != normalize_for_cross(nk["stdout"], "linux"):
                cross_diffs.append("native 跨平台 stdout 归一后不一致")
        else:
            vm_skip = (vm_skip + "；" if vm_skip else "") + \
                "输出含 OS locale / ls 所有者等环境相关文本，跨平台 stdout 不可逐字比较（单列 SKIP）"

        diffs += cross_diffs

        verdict = "FAIL" if diffs else ("SKIP" if (vm_skip or f.stem in ENV_DEPENDENT) else "PASS")
        results.append({
            "id": f.stem, "file": f.name,
            "win_run": ref, "win_vm": vm, "win_native": nw,
            "kali_run": kr, "kali_native": nk,
            "vm_skip": vm_skip, "env_dependent": f.stem in ENV_DEPENDENT,
            "diffs": diffs, "verdict": verdict,
            "source_file": str(f.relative_to(ROOT)),
        })

    write_json(FC.RESULTS / "examples.json", {"results": results})
    return results


def summarize(results):
    s = {"PASS": 0, "FAIL": 0, "SKIP": 0}
    for r in results:
        s[r["verdict"]] += 1
    return s


if __name__ == "__main__":
    res = run_all()
    print("examples:", summarize(res))
    for r in res:
        if r["verdict"] == "FAIL":
            print("FAIL", r["id"], r["diffs"])
