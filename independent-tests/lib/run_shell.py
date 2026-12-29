# -*- coding: utf-8 -*-
"""
类①执行器：原始 Linux 命令 / Shell 语义对照。
- Windows：mynux.exe vs 随附 BusyBox ash（bin/posix/sh.exe）。
- Kali：远端 mynux vs /usr/bin/dash（经 BatchMode SSH）。
同一脚本文本两侧分别执行；比较 stdout 与退出码，stderr 原样留存。
契约外的 shell 控制流用例标记 SKIP，不计失败。
"""
import json
import shutil
from pathlib import Path

from common import (ROOT, INDEP, CASES, RESULTS, WIN_MYNUX, WIN_SH, win_env,
                    run_process, ssh_run, remote_upload, remote_mkdir,
                    save_raw, write_json, DEFAULT_TIMEOUT,
                    REMOTE_MYNUX, REMOTE_DASH, REMOTE_INDEP)

CASES_DIR = CASES / "shell"


def _local_mynux(script: Path, workdir: Path):
    return run_process([str(WIN_MYNUX), "run", str(script)], cwd=str(workdir),
                       env=win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def _local_sh(script: Path, workdir: Path):
    env = win_env()
    return run_process([str(WIN_SH), str(script)], cwd=str(workdir),
                       env=env, timeout=DEFAULT_TIMEOUT, stdin_null=True)


def _remote_run(mynux_bin: str, script_rel: str, workdir_rel: str):
    cmd = f"cd {REMOTE_INDEP}/{workdir_rel} && {mynux_bin} run {REMOTE_INDEP}/{script_rel}"
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def _remote_dash(script_rel: str, workdir_rel: str):
    cmd = f"cd {REMOTE_INDEP}/{workdir_rel} && {REMOTE_DASH} {REMOTE_INDEP}/{script_rel}"
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def compare(m_rec, ref_rec):
    diffs = []
    if m_rec["exit"] != ref_rec["exit"]:
        diffs.append(f"退出码 mynux={m_rec['exit']} ref={ref_rec['exit']}")
    if m_rec["stdout"] != ref_rec["stdout"]:
        diffs.append("stdout 不一致")
    if m_rec["timed_out"]:
        diffs.append("mynux 超时")
    if ref_rec["timed_out"]:
        diffs.append("参考 shell 超时")
    if m_rec["crashed"]:
        diffs.append("mynux 崩溃")
    return diffs


def run_platform(case, side):
    """side: 'win' 或 'kali'。返回两侧记录与 diff。"""
    script = CASES_DIR / f"{case['id']}.mynux"
    work = RESULTS / "raw" / "shell" / case["id"] / side
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    if side == "win":
        mynux_rec = _local_mynux(script, work)
        ref_rec = _local_sh(script, work)
    else:
        remote_mkdir(f"work/{case['id']}/{side}")
        remote_upload(script, f"work/{case['id']}/{side}/{case['id']}.mynux")
        remote_upload(CASES_DIR / "m_helper.sh", f"work/{case['id']}/{side}/m_helper.sh")
        script_rel = f"work/{case['id']}/{side}/{case['id']}.mynux"
        work_rel = f"work/{case['id']}/{side}"
        mynux_rec = _remote_run(REMOTE_MYNUX, script_rel, work_rel)
        ref_rec = _remote_dash(script_rel, work_rel)

    save_raw("shell", f"{case['id']}_{side}_mynux", "mynux", mynux_rec)
    save_raw("shell", f"{case['id']}_{side}_ref", "ref", ref_rec)
    diffs = compare(mynux_rec, ref_rec)
    classification = case.get("classification", "compare")
    if classification == "compare":
        verdict = "FAIL" if diffs else "PASS"
    else:
        verdict = "SKIP"
    return {
        "mynux": mynux_rec,
        "ref": ref_rec,
        "diffs": diffs,
        "verdict": verdict,
        "classification": classification,
    }


def run_all():
    cases = json.loads((CASES_DIR / "manifest.json").read_text(encoding="utf-8"))
    results = []
    for case in cases:
        win = run_platform(case, "win")
        kali = run_platform(case, "kali")
        results.append({
            "id": case["id"],
            "bucket": case["bucket"],
            "title": case["title"],
            "classification": case.get("classification", "compare"),
            "note": case.get("notes", ""),
            "win": {"verdict": win["verdict"], "diffs": win["diffs"],
                    "mynux_exit": win["mynux"]["exit"], "ref_exit": win["ref"]["exit"],
                    "mynux_stdout": win["mynux"]["stdout"], "ref_stdout": win["ref"]["stdout"],
                    "mynux_stderr": win["mynux"]["stderr"], "ref_stderr": win["ref"]["stderr"]},
            "kali": {"verdict": kali["verdict"], "diffs": kali["diffs"],
                     "mynux_exit": kali["mynux"]["exit"], "ref_exit": kali["ref"]["exit"],
                     "mynux_stdout": kali["mynux"]["stdout"], "ref_stdout": kali["ref"]["stdout"],
                     "mynux_stderr": kali["mynux"]["stderr"], "ref_stderr": kali["ref"]["stderr"]},
            "source_file": str((CASES_DIR / f"{case['id']}.mynux").relative_to(ROOT)),
        })
    write_json(RESULTS / "shell_diff.json", {"results": results})
    return results


def summarize(results):
    s = {"win": {"PASS": 0, "FAIL": 0, "SKIP": 0},
         "kali": {"PASS": 0, "FAIL": 0, "SKIP": 0}}
    skip_by = {"win": {}, "kali": {}}
    for r in results:
        for side in ("win", "kali"):
            s[side][r[side]["verdict"]] += 1
            if r[side]["verdict"] == "SKIP":
                cls = r["classification"]
                skip_by[side][cls] = skip_by[side].get(cls, 0) + 1
    return s, skip_by


if __name__ == "__main__":
    res = run_all()
    s, skip_by = summarize(res)
    print("shell diff:", s)
    print("skip by class:", skip_by)
    for r in res:
        for side in ("win", "kali"):
            if r[side]["verdict"] == "FAIL":
                print("FAIL", r["id"], side, r[side]["diffs"])
