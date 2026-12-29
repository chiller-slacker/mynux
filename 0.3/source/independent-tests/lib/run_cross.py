# -*- coding: utf-8 -*-
"""
类③执行器：Windows mynux vs Kali mynux 跨平台差分（ssh BatchMode）。
同一批可移植用例分别在本地 Windows 与远端 Kali 执行；比较标准化后的 stdout 与退出码。
路径分隔符、cwd、HOME 等环境差异经 normalize_for_cross 归一后单独标注。
"""
import json
import shutil
from pathlib import Path

from common import (ROOT, INDEP, CASES, RESULTS, WIN_MYNUX, win_env, run_process,
                    ssh_run, remote_upload, remote_mkdir, save_raw, write_json,
                    normalize_for_cross, DEFAULT_TIMEOUT, REMOTE_MYNUX, REMOTE_INDEP)


def _local_run(script: Path, workdir: Path):
    return run_process([str(WIN_MYNUX), "run", str(script)], cwd=str(workdir),
                       env=win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def _remote_run(script_rel: str, workdir_rel: str):
    cmd = f"cd {REMOTE_INDEP}/{workdir_rel} && {REMOTE_MYNUX} run {REMOTE_INDEP}/{script_rel}"
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def collect_cases():
    cases = []
    # 有效语言程序
    valid = json.loads((CASES / "lang" / "valid" / "manifest.json").read_text(encoding="utf-8"))
    for c in valid:
        cases.append({
            "id": c["id"], "group": "lang-valid",
            "file": CASES / "lang" / "valid" / f"{c['id']}.mynux",
            "remote_rel": f"cross/lang/valid/{c['id']}.mynux",
            "portable": True, "note": "",
        })
    boundary = json.loads((CASES / "lang" / "boundary" / "manifest.json").read_text(encoding="utf-8"))
    for c in boundary:
        cases.append({
            "id": c["id"], "group": "lang-boundary",
            "file": CASES / "lang" / "boundary" / f"{c['id']}.mynux",
            "remote_rel": f"cross/lang/boundary/{c['id']}.mynux",
            "portable": True, "note": c.get("note", ""),
        })
    shell = json.loads((CASES / "shell" / "manifest.json").read_text(encoding="utf-8"))
    for c in shell:
        if c.get("classification") != "compare":
            continue
        cases.append({
            "id": c["id"], "group": "shell",
            "file": CASES / "shell" / f"{c['id']}.mynux",
            "remote_rel": f"cross/shell/{c['id']}.mynux",
            "portable": True, "note": c.get("notes", ""),
        })
    return cases


def run_all():
    cases = collect_cases()
    # 上传用例到远端镜像
    remote_mkdir("cross/lang/valid")
    remote_mkdir("cross/lang/boundary")
    remote_mkdir("cross/shell")
    remote_upload(CASES / "shell" / "m_helper.sh", "cross/shell/m_helper.sh")
    for c in cases:
        remote_upload(c["file"], c["remote_rel"])

    results = []
    work = RESULTS / "raw" / "cross"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    for c in cases:
        local_dir = work / c["group"] / c["id"]
        local_dir.mkdir(parents=True)
        if c["group"] == "shell":
            shutil.copy2(CASES / "shell" / "m_helper.sh", local_dir / "m_helper.sh")
        local_rec = _local_run(c["file"], local_dir)
        remote_rel_dir = f"work/cross/{c['group']}/{c['id']}"
        remote_mkdir(remote_rel_dir)
        if c["group"] == "shell":
            remote_upload(CASES / "shell" / "m_helper.sh", f"{remote_rel_dir}/m_helper.sh")
        remote_rec = _remote_run(c["remote_rel"], remote_rel_dir)

        save_raw("cross", f"{c['id']}_win", "win", local_rec)
        save_raw("cross", f"{c['id']}_kali", "kali", remote_rec)

        local_norm = normalize_for_cross(local_rec["stdout"], "windows")
        remote_norm = normalize_for_cross(remote_rec["stdout"], "linux")
        diffs = []
        if local_rec["exit"] != remote_rec["exit"]:
            diffs.append(f"退出码 win={local_rec['exit']} kali={remote_rec['exit']}")
        if local_norm != remote_norm:
            diffs.append("stdout 标准化后不一致")
        if local_rec["timed_out"]:
            diffs.append("win 超时")
        if remote_rec["timed_out"]:
            diffs.append("kali 超时")
        if local_rec["crashed"] or remote_rec["crashed"]:
            diffs.append("进程崩溃")

        verdict = "SKIP" if not c["portable"] else ("FAIL" if diffs else "PASS")
        results.append({
            "id": c["id"], "group": c["group"], "note": c["note"],
            "win_exit": local_rec["exit"], "kali_exit": remote_rec["exit"],
            "win_stdout": local_rec["stdout"], "kali_stdout": remote_rec["stdout"],
            "win_stdout_norm": local_norm, "kali_stdout_norm": remote_norm,
            "win_stderr": local_rec["stderr"], "kali_stderr": remote_rec["stderr"],
            "diffs": diffs, "verdict": verdict,
            "source_file": str(c["file"].relative_to(ROOT)),
            "win_duration_s": local_rec["duration_s"],
            "kali_duration_s": remote_rec["duration_s"],
        })

    write_json(RESULTS / "cross_platform.json", {"results": results})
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
    print("cross:", s)
    print("by group:", by)
    for r in res:
        if r["verdict"] == "FAIL":
            print("FAIL", r["id"], r["group"], r["diffs"])
