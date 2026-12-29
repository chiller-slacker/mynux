# -*- coding: utf-8 -*-
"""
0.4.0 最终复测：shell 语义差分，Windows + Kali 双端。
- 旧 64：mynux run 对照本机 BusyBox ash / 远端 dash（同一脚本可被两者解释）。
- redteam-040 14：mynux 跑 .mynux，参考 shell 跑同名 .sh。
- 分类非 compare 的用例逐项 SKIP（contract-diff / env-diff / known-gap / skip），
  不把环境缺命令或契约差异隐藏为 PASS。
原始记录落 results/final-040/raw/shell/，汇总 shell_diff.json。
"""
import json
import shutil
from pathlib import Path

import final_common as FC
from common import (ROOT, CASES, WIN_SH, win_env, run_process, ssh_run,
                    remote_upload, remote_mkdir, save_raw, write_json,
                    normalize_for_cross, DEFAULT_TIMEOUT, REMOTE_DASH,
                    REMOTE_INDEP)
from perf_common import RT_CASES

FC.ensure_dirs()

OLD_DIR = CASES / "shell"
RT_SHELL_DIR = RT_CASES / "shell"
HELPER = OLD_DIR / "m_helper.sh"


def _local_mynux(script: Path, workdir: Path):
    return run_process([str(FC.WIN_MYNUX), "run", str(script)], cwd=str(workdir),
                       env=win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def _local_sh(script: Path, workdir: Path):
    return run_process([str(WIN_SH), str(script)], cwd=str(workdir),
                       env=win_env(), timeout=DEFAULT_TIMEOUT, stdin_null=True)


def _remote_mynux(script_rel: str, workdir_rel: str):
    cmd = f"cd {REMOTE_INDEP}/{workdir_rel} && {FC.REMOTE_MYNUX} run {REMOTE_INDEP}/{script_rel}"
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def _remote_ref(script_rel: str, workdir_rel: str):
    cmd = f"cd {REMOTE_INDEP}/{workdir_rel} && {REMOTE_DASH} {REMOTE_INDEP}/{script_rel}"
    return ssh_run(cmd, timeout=DEFAULT_TIMEOUT)


def compare(m_rec, ref_rec, platform):
    diffs = []
    if m_rec["exit"] != ref_rec["exit"]:
        diffs.append(f"退出码 mynux={m_rec['exit']} ref={ref_rec['exit']}")
    if normalize_for_cross(m_rec["stdout"], platform) != normalize_for_cross(ref_rec["stdout"], platform):
        diffs.append("stdout 与参考 shell 不一致")
    if m_rec["timed_out"]:
        diffs.append("mynux 超时")
    if ref_rec["timed_out"]:
        diffs.append("参考 shell 超时")
    if m_rec["crashed"]:
        diffs.append("mynux 崩溃")
    return diffs


def _run_old(case):
    cid = case["id"]
    script = OLD_DIR / f"{cid}.mynux"
    work = FC.RESULTS / "raw" / "shell" / cid
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    win_m = _local_mynux(script, work)
    win_s = _local_sh(script, work)

    remote_mkdir(f"final-work/shell/{cid}/kali")
    remote_upload(script, f"final-work/shell/{cid}/kali/{cid}.mynux")
    remote_upload(HELPER, f"final-work/shell/{cid}/kali/m_helper.sh")
    k_m = _remote_mynux(f"final-work/shell/{cid}/kali/{cid}.mynux", f"final-work/shell/{cid}/kali")
    k_s = _remote_ref(f"final-work/shell/{cid}/kali/{cid}.mynux", f"final-work/shell/{cid}/kali")

    save_raw("shell", f"{cid}_win_mynux", "win", win_m)
    save_raw("shell", f"{cid}_win_ref", "win", win_s)
    save_raw("shell", f"{cid}_kali_mynux", "kali", k_m)
    save_raw("shell", f"{cid}_kali_ref", "kali", k_s)

    classification = case.get("classification", "compare")
    diffs = compare(win_m, win_s, "windows") + compare(k_m, k_s, "linux")
    if classification == "compare":
        verdict = "FAIL" if diffs else "PASS"
    else:
        verdict = "SKIP"
        if diffs:
            diffs.append(f"[分类 {classification} 已单列 SKIP，以下差异仅记录]")
    return {
        "id": cid, "source": "old", "bucket": case.get("bucket", ""),
        "title": case.get("title", ""), "classification": classification,
        "note": case.get("notes", ""),
        "win": {"verdict": verdict, "diffs": compare(win_m, win_s, "windows"),
                "mynux_exit": win_m["exit"], "ref_exit": win_s["exit"],
                "mynux_stdout": win_m["stdout"], "ref_stdout": win_s["stdout"]},
        "kali": {"verdict": verdict, "diffs": compare(k_m, k_s, "linux"),
                 "mynux_exit": k_m["exit"], "ref_exit": k_s["exit"],
                 "mynux_stdout": k_m["stdout"], "ref_stdout": k_s["stdout"]},
        "all_diffs": diffs, "verdict": verdict,
        "source_file": str(script.relative_to(ROOT)),
    }


def _run_rt(case):
    cid = case["id"]
    mynux_script = RT_SHELL_DIR / f"{cid}.mynux"
    ref_script = RT_SHELL_DIR / f"{cid}.sh"
    work = FC.RESULTS / "raw" / "shell" / cid
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    win_m = _local_mynux(mynux_script, work)
    win_s = _local_sh(ref_script, work)

    remote_mkdir(f"final-work/shell/{cid}/kali")
    remote_upload(mynux_script, f"final-work/shell/{cid}/kali/{cid}.mynux")
    remote_upload(ref_script, f"final-work/shell/{cid}/kali/{cid}.sh")
    k_m = _remote_mynux(f"final-work/shell/{cid}/kali/{cid}.mynux", f"final-work/shell/{cid}/kali")
    k_s = _remote_ref(f"final-work/shell/{cid}/kali/{cid}.sh", f"final-work/shell/{cid}/kali")

    save_raw("shell", f"{cid}_win_mynux", "win", win_m)
    save_raw("shell", f"{cid}_win_ref", "win", win_s)
    save_raw("shell", f"{cid}_kali_mynux", "kali", k_m)
    save_raw("shell", f"{cid}_kali_ref", "kali", k_s)

    diffs = compare(win_m, win_s, "windows") + compare(k_m, k_s, "linux")
    verdict = "FAIL" if diffs else "PASS"
    return {
        "id": cid, "source": "rt", "category": case.get("category", ""),
        "title": "", "classification": "compare", "note": case.get("note", ""),
        "win": {"verdict": verdict, "diffs": compare(win_m, win_s, "windows"),
                "mynux_exit": win_m["exit"], "ref_exit": win_s["exit"],
                "mynux_stdout": win_m["stdout"], "ref_stdout": win_s["stdout"]},
        "kali": {"verdict": verdict, "diffs": compare(k_m, k_s, "linux"),
                 "mynux_exit": k_m["exit"], "ref_exit": k_s["exit"],
                 "mynux_stdout": k_m["stdout"], "ref_stdout": k_s["stdout"]},
        "all_diffs": diffs, "verdict": verdict,
        "source_file": str(mynux_script.relative_to(ROOT)),
    }


def run_all():
    old = json.loads((OLD_DIR / "manifest.json").read_text(encoding="utf-8"))
    rt = json.loads((RT_SHELL_DIR / "manifest.json").read_text(encoding="utf-8"))
    results = [_run_old(c) for c in old] + [_run_rt(c) for c in rt]
    write_json(FC.RESULTS / "shell_diff.json", {"results": results})
    return results


def summarize(results):
    s = {"win": {"PASS": 0, "FAIL": 0, "SKIP": 0},
         "kali": {"PASS": 0, "FAIL": 0, "SKIP": 0}}
    for r in results:
        for side in ("win", "kali"):
            s[side][r[side]["verdict"]] += 1
    return s


if __name__ == "__main__":
    res = run_all()
    print("shell:", summarize(res))
    for r in res:
        if r["verdict"] == "FAIL":
            print("FAIL", r["id"], r["all_diffs"])
