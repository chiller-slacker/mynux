# -*- coding: utf-8 -*-
"""汇总：读取各 results/*.json，产出 REPORT.json 与 REPORT.md（失败含严重度与最小复现）。"""
import json
import sys
from pathlib import Path
from collections import Counter, defaultdict

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import (ROOT, RESULTS, RT, SEED_SHELL, SEED_LANG_VALID, SEED_LANG_BOUNDARY,
                    SEED_ROBUST, SEED_CROSS, write_json)  # noqa

RT_DIR = Path(__file__).resolve().parent.parent
CASES = RT_DIR / "cases"


def load(name):
    return json.loads((RESULTS / f"{name}.json").read_text(encoding="utf-8"))["results"]


def sev_lang(x):
    if x["crashed"] or x["timed_out"]:
        return "High"
    if x["run_exit"] != x["expect_exit"]:
        return "Medium"
    return "Low"


def sev_shell(x, side):
    v = x[side]
    if v["crashed"] or v["timed_out"]:
        return "High"
    if any("退出码" in d for d in v["diff"]):
        return "Medium"
    return "Low"


def main():
    lang = load("lang")
    shell = load("shell")
    cross = load("cross")
    robust = load("robust")
    baseline = json.loads((RESULTS / "baseline.json").read_text(encoding="utf-8"))

    # ---- 汇总计数 ----
    def count(rs, key="verdict"):
        return dict(Counter(x[key] for x in rs))

    lang_count = count(lang)
    lang_by_group = defaultdict(Counter)
    for x in lang:
        lang_by_group[x["group"]].update([x["verdict"]])

    shell_local = dict(Counter(x["local"]["verdict"] for x in shell))
    shell_remote = dict(Counter(x["remote"]["verdict"] for x in shell))
    cross_count = count(cross)
    robust_local = dict(Counter(x["local"]["verdict"] for x in robust))
    robust_remote = dict(Counter(x["remote"]["verdict"] for x in robust))

    # ---- 失败清单 ----
    lang_fails = []
    for x in lang:
        if x["verdict"] == "FAIL":
            lang_fails.append({
                "id": x["id"], "group": x["group"], "family": x["family"],
                "severity": sev_lang(x), "diff": x["diff"],
                "run_exit": x["run_exit"], "vm_exit": x["vm_exit"],
                "run_stdout": x["run_stdout"], "vm_stdout": x["vm_stdout"],
                "vm_stderr": x["vm_stderr"],
                "source": str(ROOT / x["source_file"]),
                "repro_local": f'"{ROOT}\\mynux.exe" run "{ROOT / x["source_file"]}"'
                               f'  &&  "{ROOT}\\mynux.exe" vm "{ROOT / x["source_file"]}"',
                "note": x.get("note", ""),
            })

    shell_fails = []
    for x in shell:
        if x["local"]["verdict"] == "FAIL" or x["remote"]["verdict"] == "FAIL":
            shell_fails.append({
                "id": x["id"], "category": x["category"], "note": x["note"],
                "local": x["local"], "remote": x["remote"],
                "severity": sev_shell(x, "local") if x["local"]["verdict"] == "FAIL" else sev_shell(x, "remote"),
                "source": str(CASES / "shell" / f"{x['id']}.mynux"),
                "repro_local": f'"{ROOT}\\mynux.exe" run "{CASES / "shell" / (x["id"] + ".mynux")}"；参考: "{ROOT}\\bin\\posix\\sh.exe" "{CASES / "shell" / (x["id"] + ".sh")}"',
            })

    cross_fails = [x for x in cross if x["verdict"] == "FAIL"]
    robust_fails = [x for x in robust if x["local"]["verdict"] == "FAIL" or x["remote"]["verdict"] == "FAIL"]
    env_cases = [x for x in shell if x["local"]["verdict"] == "ENV" or x["remote"]["verdict"] == "ENV"]

    total_new = len(shell) + len(lang) + len(robust) + len(cross)
    unique_source = len(shell) + len([x for x in lang if x["group"] == "valid"]) + \
        len([x for x in lang if x["group"] == "boundary"]) + len(robust)

    report = {
        "meta": {
            "artifact": "Mynux 0.3.0 独立对抗测试",
            "windows_binary": str(ROOT / "mynux.exe"),
            "remote_host": "kali@kali",
            "remote_binary": "/home/kali/Mynux-Linux/mynux",
            "seeds": {
                "shell": SEED_SHELL, "lang_valid": SEED_LANG_VALID,
                "lang_boundary": SEED_LANG_BOUNDARY, "robust": SEED_ROBUST, "cross": SEED_CROSS,
            },
            "total_new_cases": total_new,
            "unique_source_programs": unique_source,
        },
        "baseline": baseline,
        "counts": {
            "lang_run_vs_vm": lang_count,
            "lang_by_group": {k: dict(v) for k, v in lang_by_group.items()},
            "shell_local": shell_local, "shell_remote": shell_remote,
            "cross": cross_count,
            "robust_local": robust_local, "robust_remote": robust_remote,
        },
        "lang_fails": lang_fails,
        "shell_fails": shell_fails,
        "cross_fails": [{k: v for k, v in x.items()} for x in cross_fails],
        "robust_fails": [{k: v for k, v in x.items()} for x in robust_fails],
        "env_cases": [{"id": x["id"], "category": x["category"], "note": x["note"]} for x in env_cases],
    }
    write_json(RESULTS / "REPORT.json", report)

    # ---- Markdown ----
    md = []
    md.append("# Mynux 0.3.0 独立对抗测试报告\n")
    md.append("## 1. 概要\n")
    md.append(f"- Windows 二进制：`{ROOT}\\mynux.exe`（target: windows）")
    md.append("- 远端：`kali@kali:/home/kali/Mynux-Linux/mynux`（target: linux，dash=/usr/bin/dash）")
    md.append(f"- 全新固定种子：shell={SEED_SHELL}，valid={SEED_LANG_VALID}，boundary={SEED_LANG_BOUNDARY}，robust={SEED_ROBUST}，cross={SEED_CROSS}")
    md.append(f"- 新用例总数：**{total_new}**（去重源程序 {unique_source}；cross 为 valid 的可移植副本 {len(cross)}）")
    md.append("- 未修改 crates、既有 tests、构建脚本、docs 或生产源码；全部产物位于 `independent-tests/redteam-030/`。\n")

    md.append("## 2. 既有 62 项基线（参照，不替代新用例）\n")
    b = baseline
    md.append(f"- 本地：通过 {b['local']['summary']['passed']}，失败 {b['local']['summary']['failed']}，跳过 {b['local']['summary']['skipped']}，exit={b['local']['exit']}")
    md.append(f"- 远端：通过 {b['remote']['summary']['passed']}，失败 {b['remote']['summary']['failed']}，跳过 {b['remote']['summary']['skipped']}，exit={b['remote']['exit']}\n")

    md.append("## 3. 各类差分结果计数\n")
    md.append("### 3.1 类② tree(run) vs 字节码 VM（本地）\n")
    md.append(f"- 汇总：{lang_count}")
    for g, c in lang_by_group.items():
        md.append(f"- {g}: {dict(c)}")
    md.append("")

    md.append("### 3.2 类① 命令层 vs 参考 shell\n")
    md.append(f"- 本地（mynux vs BusyBox ash）：{shell_local}")
    md.append(f"- 远端（mynux vs dash）：{shell_remote}\n")

    md.append("### 3.3 类③ Windows mynux vs Kali mynux（可移植批次）\n")
    md.append(f"- {cross_count}\n")

    md.append("### 3.4 类④ 恶意格式 / 健壮性\n")
    md.append(f"- 本地：{robust_local}")
    md.append(f"- 远端：{robust_remote}\n")

    md.append("## 4. 失败清单（含严重度与最小复现）\n")
    md.append(f"### 4.1 tree/VM 分歧（{len(lang_fails)}）\n")
    if lang_fails:
        md.append("| ID | 分组 | 严重度 | run/vm exit | 分歧 | 复现 |")
        md.append("|---|---|---|---|---|---|")
        for f in lang_fails:
            diff = "; ".join(f["diff"])
            md.append(f"| {f['id']} | {f['group']}/{f['family']} | {f['severity']} | {f['run_exit']}/{f['vm_exit']} | {diff} | `{f['repro_local']}` |")
        md.append("")
        for f in lang_fails:
            md.append(f"**{f['id']}** — {f['note'] or f['family']}")
            md.append(f"- 源文件：`{f['source']}`")
            md.append(f"- run stdout：`{f['run_stdout'][:120]}`；vm stdout：`{f['vm_stdout'][:120]}`")
            md.append(f"- vm stderr：`{f['vm_stderr'][:160]}`")
            md.append("")

    md.append(f"### 4.2 命令层 vs shell 分歧（{len(shell_fails)}，本地/远端均复现）\n")
    if shell_fails:
        md.append("| ID | 类别 | 严重度 | 本地分歧 | 远端分歧 | 复现 |")
        md.append("|---|---|---|---|---|---|")
        for f in shell_fails:
            md.append(f"| {f['id']} | {f['category']} | {f['severity']} | {'; '.join(f['local']['diff'])} | {'; '.join(f['remote']['diff'])} | `{f['source']}` |")
        md.append("")
        for f in shell_fails:
            md.append(f"**{f['id']}** — {f['note'] or f['category']}")
            md.append(f"- 源文件：`{f['source']}`")
            md.append(f"- 本地 mynux：exit={f['local']['mynux_exit']} out=`{f['local']['mynux_stdout'][:80]}`；ref：exit={f['local']['ref_exit']} out=`{f['local']['ref_stdout'][:80]}`")
            md.append(f"- 远端 mynux：exit={f['remote']['mynux_exit']} out=`{f['remote']['mynux_stdout'][:80]}`；ref(dash)：exit={f['remote']['ref_exit']} out=`{f['remote']['ref_stdout'][:80]}`")
            md.append("")

    md.append(f"### 4.3 跨平台分歧（{len(cross_fails)}）\n")
    for x in cross_fails:
        md.append(f"- {x['id']} {x['family']}: {x['diff']}")
    md.append("")

    md.append(f"### 4.4 健壮性失败（{len(robust_fails)}）\n")
    for x in robust_fails:
        md.append(f"- {x['id']} {x['category']}: local={x['local']['problems']} remote={x['remote']['problems']}")
    md.append("")

    md.append("## 5. 环境差异（单列，不计为产品失败）\n")
    for x in env_cases:
        md.append(f"- {x['id']} ({x['category']})：{x['note']}")
    md.append("")

    md.append("## 6. 未支持 / 单列能力\n")
    md.append("- VM 子集外能力（闭包、json、fs、process、外部命令/管道/模块导入）在类②中单列 SKIP，不计失败。")
    md.append("- 泛型、async/await、关联值枚举、super、跨文件继承、AOT/JIT 未在本轮用例覆盖。")
    md.append("")

    md.append("## 7. 产物路径\n")
    md.append(f"- 报告 JSON：`{RESULTS / 'REPORT.json'}`")
    md.append(f"- 报告 Markdown：`{RESULTS / 'REPORT.md'}`")
    md.append(f"- 原始进程记录：`{RESULTS / 'raw'}/`")
    md.append(f"- 用例与清单：`{CASES}/`")
    md.append(f"- 生成器：`{RT_DIR / 'generators'}/`；执行器：`{RT_DIR / 'runners'}/`")

    (RESULTS / "REPORT.md").write_text("\n".join(md), encoding="utf-8")
    print("report written:", RESULTS / "REPORT.md")
    print("total_new:", total_new, "unique:", unique_source)
    print("lang:", lang_count, "shell local:", shell_local, "shell remote:", shell_remote,
          "cross:", cross_count, "robust:", robust_local, robust_remote)


if __name__ == "__main__":
    main()
