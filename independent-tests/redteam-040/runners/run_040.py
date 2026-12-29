# -*- coding: utf-8 -*-
"""redteam-040 执行器：本地 Windows + 远端 Kali，三后端 run/vm/native 对照。
- 参考后端：run（tree-walk）。
- native：Unsupported 时回退 run，因此 native 必须与 run 退出码/输出一致。
- VM 子集外（闭包/import/外部命令）单列 SKIP，不计失败。
- shell：mynux vs 本地 ash / 远端 dash，对照退出码与规范化 stdout。
"""
import json
import subprocess
import sys
import tarfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, RT, CASES, RESULTS, WIN_MYNUX, WIN_SH, win_env, run_process,
                    ssh_run, write_json, save_raw, normalize_for_cross, REMOTE_RT,
                    REMOTE_HOST, SSH_OPTS, DEFAULT_TIMEOUT)  # noqa: E402

LANG_DIR = CASES / "lang"
SHELL_DIR = CASES / "shell"


def upload_remote():
    ssh_run(f"mkdir -p {REMOTE_RT}/cases/lang {REMOTE_RT}/cases/shell {REMOTE_RT}/tmp")
    tar_path = RESULTS / "cases.tar"
    with tarfile.open(tar_path, "w") as tar:
        for f in LANG_DIR.iterdir():
            tar.add(str(f), arcname="lang/" + f.name)
        for f in SHELL_DIR.iterdir():
            tar.add(str(f), arcname="shell/" + f.name)
    subprocess.run(["scp"] + SSH_OPTS + [str(tar_path), f"{REMOTE_HOST}:{REMOTE_RT}/cases.tar"],
                   capture_output=True, timeout=60)
    subprocess.run(["scp"] + SSH_OPTS +
                   [str(Path(__file__).resolve().parent.parent / "remote_exec_040.py"),
                    f"{REMOTE_HOST}:{REMOTE_RT}/remote_exec_040.py"],
                   capture_output=True, timeout=60)
    ssh_run(f"cd {REMOTE_RT} && tar xf cases.tar -C cases && rm cases.tar")


def remote_run(mode):
    rec = ssh_run(f"python3 {REMOTE_RT}/remote_exec_040.py {mode}", timeout=120.0)
    if rec["exit"] != 0:
        raise RuntimeError(f"远端 {mode} 执行失败: {rec['stderr']}")
    return {x["id"]: x for x in json.loads(rec["stdout"])}


def _be(argv, file):
    return run_process(argv, cwd=str(ROOT), env=win_env(),
                       timeout=DEFAULT_TIMEOUT, stdin_null=True)


def cmp_be(ref, be, label):
    diffs = []
    if be["exit"] != ref["exit"]:
        diffs.append(f"{label} exit {be['exit']} != ref {ref['exit']}")
    if be["stdout"] != ref["stdout"]:
        diffs.append(f"{label} stdout 不一致: {be['stdout']!r} != ref {ref['stdout']!r}")
    if be["timed_out"]:
        diffs.append(f"{label} 超时")
    if be["crashed"]:
        diffs.append(f"{label} 崩溃")
    return diffs


def run_lang():
    mani = json.loads((LANG_DIR / "manifest.json").read_text(encoding="utf-8"))
    remote = remote_run("lang")
    results = []
    for c in mani:
        cid = c["id"]
        f = LANG_DIR / f"{cid}.mynux"
        run = _be([str(WIN_MYNUX), "run", str(f)], f)
        vm = _be([str(WIN_MYNUX), "vm", str(f)], f)
        native = _be([str(WIN_MYNUX), "native", str(f)], f)
        save_raw("lang", cid, "run", run)
        save_raw("lang", cid, "vm", vm)
        save_raw("lang", cid, "native", native)

        r = remote.get(cid, {}).get("results", {})
        r_run, r_vm, r_native = r.get("run"), r.get("vm"), r.get("native")
        expect = c["expect_exit"]
        diffs = []
        skip_reason = ""

        # 参考后端 run
        if run["exit"] != expect:
            diffs.append(f"run exit {run['exit']} != 期望 {expect}")
        if run["timed_out"]:
            diffs.append("run 超时")
        if run["crashed"]:
            diffs.append("run 崩溃")

        # native：必须与 run 一致（Unsupported 回退 run）
        diffs += cmp_be(run, native, "native")

        # vm（子集外单列 SKIP）
        if c["vm_compatible"]:
            diffs += cmp_be(run, vm, "vm")
        else:
            skip_reason = "闭包/import/外部命令，VM 子集外单列 SKIP"

        # 远端 run 跨平台对照
        if r_run:
            loc_norm = normalize_for_cross(run["stdout"], "windows")
            rem_norm = normalize_for_cross(r_run["stdout"], "linux")
            if r_run["exit"] != run["exit"]:
                diffs.append(f"远端 run exit {r_run['exit']} != 本地 {run['exit']}")
            if loc_norm != rem_norm:
                diffs.append("远端 run stdout 与本地不一致")
            if r_run["timed_out"]:
                diffs.append("远端 run 超时")
            if r_run["crashed"]:
                diffs.append("远端 run 崩溃")
            # 远端 native/vm 与远端 run 对照
            if r_native:
                diffs += cmp_be(r_run, r_native, "远端 native")
            if c["vm_compatible"] and r_vm:
                diffs += cmp_be(r_run, r_vm, "远端 vm")

        verdict = "FAIL" if diffs else ("SKIP" if skip_reason and run["exit"] == expect else "PASS")
        results.append({
            "id": cid, "group": c["group"], "family": c["family"],
            "expect_exit": expect, "vm_compatible": c["vm_compatible"],
            "note": c["note"],
            "local": {"run": run, "vm": vm, "native": native},
            "remote": {"run": r_run, "vm": r_vm, "native": r_native},
            "verdict": verdict, "diff": diffs, "skip_reason": skip_reason,
            "source_file": str(f.relative_to(ROOT)),
        })
    write_json(RESULTS / "lang.json", {"results": results})
    return results


def run_shell():
    mani = json.loads((SHELL_DIR / "manifest.json").read_text(encoding="utf-8"))
    remote = remote_run("shell")
    results = []
    for c in mani:
        cid = c["id"]
        f = SHELL_DIR / f"{cid}.mynux"
        ref = SHELL_DIR / f"{cid}.sh"
        m = _be([str(WIN_MYNUX), "run", str(f)], f)
        s = run_process([str(WIN_SH), str(ref)], cwd=str(ROOT), env=win_env(),
                        timeout=DEFAULT_TIMEOUT, stdin_null=True)
        save_raw("shell", cid, "local-mynux", m)
        save_raw("shell", cid, "local-ash", s)
        rr = remote.get(cid, {})
        r_m, r_s = rr.get("mynux"), rr.get("ref")

        diffs = []
        # 本地 ash 对照
        if m["exit"] != s["exit"]:
            diffs.append(f"本地 exit mynux={m['exit']} ash={s['exit']}")
        if normalize_for_cross(m["stdout"], "windows") != normalize_for_cross(s["stdout"], "windows"):
            diffs.append("本地 stdout 与 ash 不一致")
        if m["timed_out"] or s["timed_out"]:
            diffs.append("本地超时")
        # 远端 dash 对照
        if r_m and r_s:
            if r_m["exit"] != r_s["exit"]:
                diffs.append(f"远端 exit mynux={r_m['exit']} dash={r_s['exit']}")
            if normalize_for_cross(r_m["stdout"], "linux") != normalize_for_cross(r_s["stdout"], "linux"):
                diffs.append("远端 stdout 与 dash 不一致")
            if r_m["timed_out"]:
                diffs.append("远端超时")
        verdict = "FAIL" if diffs else "PASS"
        results.append({
            "id": cid, "category": c["category"], "note": c["note"],
            "local": {"mynux": m, "ref": s},
            "remote": {"mynux": r_m, "ref": r_s},
            "verdict": verdict, "diff": diffs,
        })
    write_json(RESULTS / "shell.json", {"results": results})
    return results


def summarize(results):
    import collections
    return dict(collections.Counter(x["verdict"] for x in results))


if __name__ == "__main__":
    upload_remote()
    lang = run_lang()
    shell = run_shell()
    print("lang:", summarize(lang))
    print("shell:", summarize(shell))
    for x in [y for y in lang if y["verdict"] == "FAIL"][:30]:
        print("FAIL", x["id"], x["group"], x["diff"])
    for x in [y for y in shell if y["verdict"] == "FAIL"][:30]:
        print("FAIL-SH", x["id"], x["diff"])
