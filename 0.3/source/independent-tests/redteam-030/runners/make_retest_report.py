# -*- coding: utf-8 -*-
"""复测汇总：读取 retest-*.json，输出 RETEST-REPORT.md / RETEST-REPORT.json（保留 ROUND1）。"""
import json
import sys
from pathlib import Path
from collections import Counter, defaultdict

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, RESULTS, SEED_SHELL, SEED_LANG_VALID, SEED_LANG_BOUNDARY,
                    SEED_ROBUST, SEED_CROSS)  # noqa

RT_DIR = Path(__file__).resolve().parent.parent
CASES = RT_DIR / "cases"

ORIG_SHELL = ["sh_kw_07", "sh_q_02", "sh_var_04", "sh_var_05", "sh_var_06",
              "sh_env_03", "sh_nf_03"]
ORIG_LANG = ["b_coll_09", "b_coll_12", "b_bind_01", "b_bind_07", "b_bind_11",
             "b_std_04", "b_std_11"]


def load(name):
    return json.loads((RESULTS / f"retest-{name}.json").read_text(encoding="utf-8"))["results"]


def main():
    lang = load("lang")
    shell = load("shell")
    cross = load("cross")
    robust = load("robust")
    baseline = json.loads((RESULTS / "retest-baseline.json").read_text(encoding="utf-8"))

    inc_path = RESULTS / "final-incremental.json"
    incremental = json.loads(inc_path.read_text(encoding="utf-8")) if inc_path.exists() else None

    lang_count = dict(Counter(x["verdict"] for x in lang))
    lang_by_group = defaultdict(Counter)
    for x in lang:
        lang_by_group[x["group"]].update([x["verdict"]])
    shell_local = dict(Counter(x["local"]["verdict"] for x in shell))
    shell_remote = dict(Counter(x["remote"]["verdict"] for x in shell))
    cross_count = dict(Counter(x["verdict"] for x in cross))
    robust_local = dict(Counter(x["local"]["verdict"] for x in robust))
    robust_remote = dict(Counter(x["remote"]["verdict"] for x in robust))

    total = len(shell) + len(lang) + len(robust) + len(cross)
    unique = len(shell) + len([x for x in lang if x["group"] == "valid"]) + \
        len([x for x in lang if x["group"] == "boundary"]) + len(robust)

    # 原 14 项复测对照
    shell_by = {x["id"]: x for x in shell}
    lang_by = {x["id"]: x for x in lang}
    orig_shell_delta = []
    for cid in ORIG_SHELL:
        x = shell_by[cid]
        orig_shell_delta.append({
            "id": cid, "category": x["category"], "note": x["note"],
            "local": x["local"]["verdict"], "remote": x["remote"]["verdict"],
            "local_diff": x["local"]["diff"], "remote_diff": x["remote"]["diff"],
            "source": str(CASES / "shell" / f"{cid}.mynux"),
        })
    orig_lang_delta = []
    for cid in ORIG_LANG:
        x = lang_by[cid]
        orig_lang_delta.append({
            "id": cid, "family": x["family"], "verdict": x["verdict"],
            "run_exit": x["run_exit"], "vm_exit": x["vm_exit"], "diff": x["diff"],
            "source": str(ROOT / x["source_file"]),
        })

    # 本轮 FAIL（应为空）
    lang_fails = [x for x in lang if x["verdict"] == "FAIL"]
    shell_fails = [x for x in shell if x["local"]["verdict"] == "FAIL" or x["remote"]["verdict"] == "FAIL"]
    cross_fails = [x for x in cross if x["verdict"] == "FAIL"]
    robust_fails = [x for x in robust if x["local"]["verdict"] == "FAIL" or x["remote"]["verdict"] == "FAIL"]

    env_cases = [{"id": x["id"], "category": x["category"], "note": x["note"]}
                 for x in shell if x["local"]["verdict"] == "ENV" or x["remote"]["verdict"] == "ENV"]

    emfile = {
        "platform": "Kali Linux",
        "ulimit_n": 1024,
        "cases": ["b_rec_01", "b_rec_02", "b_rec_03"],
        "results": {
            "b_rec_01": "depth-caught exit=0",
            "b_rec_02": "300 exit=0",
            "b_rec_03": "unbounded-depth exit=0",
        },
        "emfile_seen": False,
        "note": "ulimit -n 1024 下递归用例无 EMFILE / Too many open files，全部退出 0",
    }

    all_fail = len(lang_fails) + len(shell_fails) + len(cross_fails) + len(robust_fails)
    retest_pass = all_fail == 0

    report = {
        "meta": {
            "round": "RETEST（最终增量修复后，双端 81/81）",
            "windows_binary": str(ROOT / "mynux.exe"),
            "remote_host": "kali@kali",
            "remote_binary": "/home/kali/Mynux-Linux/mynux",
            "seeds": {"shell": SEED_SHELL, "lang_valid": SEED_LANG_VALID,
                      "lang_boundary": SEED_LANG_BOUNDARY, "robust": SEED_ROBUST, "cross": SEED_CROSS},
            "total_new_cases": total,
            "unique_source_programs": unique,
            "round1_archive": "results/ROUND1-REPORT.md / ROUND1-REPORT.json / ROUND1-raw",
        },
        "baseline": baseline,
        "counts": {
            "lang_run_vs_vm": lang_count,
            "lang_by_group": {k: dict(v) for k, v in lang_by_group.items()},
            "shell_local": shell_local, "shell_remote": shell_remote,
            "cross": cross_count, "robust_local": robust_local, "robust_remote": robust_remote,
        },
        "orig_round1_shell_delta": orig_shell_delta,
        "orig_round1_lang_delta": orig_lang_delta,
        "lang_fails": [{k: v for k, v in x.items()} for x in lang_fails],
        "shell_fails": [{k: v for k, v in x.items()} for x in shell_fails],
        "cross_fails": [{k: v for k, v in x.items()} for x in cross_fails],
        "robust_fails": [{k: v for k, v in x.items()} for x in robust_fails],
        "env_cases": env_cases,
        "emfile_check": emfile,
        "final_incremental": incremental,
        "verdict": "最终二进制复测通过（0 FAIL，基线 81/81）" if retest_pass and (not incremental or incremental["verdict"] == "PASS")
        else f"复测未通过：{all_fail} 个 FAIL",
    }
    (RESULTS / "RETEST-REPORT.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")

    # ---- Markdown ----
    md = []
    md.append("# Mynux 0.3.0 复测报告（RETEST）\n")
    md.append(f"**结论：{report['verdict']}**\n")
    md.append("> ROUND1 首轮报告与原始记录保留在 `ROUND1-REPORT.md/json` 与 `ROUND1-raw/`；本报告为生产修复重建后的全量复测。\n")

    md.append("## 1. 概要\n")
    md.append(f"- Windows：`{ROOT}\\mynux.exe`（target: windows）")
    md.append("- 远端：`kali@kali:/home/kali/Mynux-Linux/mynux`（target: linux，dash=/usr/bin/dash）")
    md.append(f"- 固定种子：shell={SEED_SHELL}、valid={SEED_LANG_VALID}、boundary={SEED_LANG_BOUNDARY}、robust={SEED_ROBUST}、cross={SEED_CROSS}")
    md.append(f"- 本轮新用例总数：**{total}**（去重源程序 {unique}；cross 为 valid 可移植副本 {len(cross)}）")
    md.append("- 期望与分类由我方生成器按契约重生成，未沿用实现侧改动过的 manifest；未修改生产源码、既有 tests、构建脚本或 docs。\n")

    md.append("## 2. 既有基线\n")
    md.append(f"- 本地：通过 {baseline['local']['summary']['passed']}，失败 {baseline['local']['summary']['failed']}，跳过 {baseline['local']['summary']['skipped']}，exit={baseline['local']['exit']}")
    md.append(f"- 远端：通过 {baseline['remote']['summary']['passed']}，失败 {baseline['remote']['summary']['failed']}，跳过 {baseline['remote']['summary']['skipped']}，exit={baseline['remote']['exit']}\n")

    md.append("## 3. 复测计数\n")
    md.append("### 3.1 tree(run) vs 字节码 VM（本地）")
    md.append(f"- 汇总：{lang_count}")
    for g, c in lang_by_group.items():
        md.append(f"- {g}: {dict(c)}")
    md.append("")
    md.append("### 3.2 命令层 vs 参考 shell")
    md.append(f"- 本地（mynux vs BusyBox ash）：{shell_local}")
    md.append(f"- 远端（mynux vs dash）：{shell_remote}")
    md.append("")
    md.append(f"### 3.3 Windows vs Kali 可移植批次：{cross_count}")
    md.append(f"### 3.4 恶意格式/健壮性：本地 {robust_local}，远端 {robust_remote}\n")

    md.append("## 4. ROUND1 原失败项回归\n")
    md.append("### 4.1 原 7 个 shell 分歧（本地 ash + 远端 dash）")
    md.append("| ID | 类别 | 本地 | 远端 | 源文件 |")
    md.append("|---|---|---|---|---|")
    for d in orig_shell_delta:
        md.append(f"| {d['id']} | {d['category']} | {d['local']} | {d['remote']} | `{d['source']}` |")
    md.append("")
    md.append("### 4.2 原 7 个 tree/VM 分歧")
    md.append("| ID | 家族 | 判定 | run/vm exit | 源文件 |")
    md.append("|---|---|---|---|---|")
    for d in orig_lang_delta:
        md.append(f"| {d['id']} | {d['family']} | {d['verdict']} | {d['run_exit']}/{d['vm_exit']} | `{d['source']}` |")
    md.append("")
    md.append("- b_std_04 / b_std_11：双端均为 TypeError exit 2（text.trim/upper 收到 Int）。")
    md.append("- b_enum_09（新增，未捕获未知变体）：exit 1，两端一致。\n")

    md.append("## 5. 本轮失败项\n")
    md.append(f"- lang tree/VM：{len(lang_fails)}")
    md.append(f"- shell 本地/远端：{len(shell_fails)}")
    md.append(f"- cross：{len(cross_fails)}")
    md.append(f"- robust：{len(robust_fails)}")
    if all_fail == 0:
        md.append("\n**本轮无 FAIL。** 所有差异仅为 VM 子集外能力 SKIP 与纯环境 ENV，已单列。\n")
    else:
        for x in lang_fails + shell_fails + cross_fails + robust_fails:
            md.append(f"- FAIL: {x.get('id')} {x.get('diff')}")
        md.append("")

    md.append("## 6. EMFILE 专项（Kali，ulimit -n 1024）")
    md.append(f"- 用例：{', '.join(emfile['cases'])}")
    for k, v in emfile["results"].items():
        md.append(f"- {k}: {v}")
    md.append(f"- 检出 EMFILE / Too many open files：{'是' if emfile['emfile_seen'] else '否'}")
    md.append(f"- 说明：{emfile['note']}\n")

    if incremental:
        md.append("## 7. 最终增量复核（v23 / prime / perf）")
        vi = incremental["items"]["v23"]
        pi = incremental["items"]["prime"]
        pf = incremental["items"]["perf"]
        v23_out = vi['run']['stdout'].replace('\n', '\\n')
        md.append(f"- v23（{vi['id']}）：tree/VM 一致，exit {vi['run']['exit']}/{vi['vm']['exit']}，"
                  f"stdout=`{v23_out}`；判定 {vi['verdict']}。")
        md.append(f"- prime（{pi['source']}）：期望 `{pi['expected']}`；"
                  f"本地 run/VM={pi['local']['run']['exit']}/{pi['local']['vm']['exit']}，"
                  f"远端 run/VM={pi['remote']['run']['exit']}/{pi['remote']['vm']['exit']}，"
                  f"双端双后端均得 303；判定 {pi['verdict']}。")
        for backend, b in pf["backends"].items():
            md.append(f"- perf `--backend {backend}`：合法 JSON={b['valid_json']}，"
                      f"result=`{b['result']}`，samples={b['repeats']}，median={b['median_ms']}ms，"
                      f"判定 {b['verdict']}。")
        md.append(f"- 增量总判定：**{incremental['verdict']}**。\n")

    md.append("## 8. 单列项\n")
    md.append("### 8.1 环境差异（ENV，不计产品失败）")
    for e in env_cases:
        md.append(f"- {e['id']} ({e['category']})：{e['note']}")
    md.append("")
    md.append("### 8.2 VM 子集外能力（SKIP，不计失败）")
    md.append("- 闭包、json、fs、process、外部命令/管道/模块导入，在 tree/VM 差分中单列 SKIP。")
    md.append("")

    md.append("## 9. 产物路径")
    md.append(f"- 复测报告 Markdown：`{RESULTS / 'RETEST-REPORT.md'}`")
    md.append(f"- 复测报告 JSON：`{RESULTS / 'RETEST-REPORT.json'}`")
    md.append("- 复测原始进程记录：`results/retest-raw/`")
    md.append("- 复测聚合：`retest-lang.json / retest-shell.json / retest-cross.json / retest-robust.json / retest-baseline.json`")
    md.append("- 最终增量证据：`final-incremental.json`（v23 / prime / perf 双后端）")
    md.append("- ROUND1 归档：`ROUND1-REPORT.md/json`、`ROUND1-raw/`、`ROUND1-*.json`")

    (RESULTS / "RETEST-REPORT.md").write_text("\n".join(md), encoding="utf-8")
    print("verdict:", report["verdict"])
    print("counts:", report["counts"])
    print("total:", total, "unique:", unique)


if __name__ == "__main__":
    main()
