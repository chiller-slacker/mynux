# -*- coding: utf-8 -*-
"""redteam-040 报告生成：读取 lang.json / shell.json / evidence.json，输出 REPORT.md / REPORT.json。
保留 redteam-030 既有套件与报告，不覆盖；首轮快照 results/INITIAL/ 保持不动。"""
import json
import sys
from pathlib import Path
from collections import Counter, defaultdict

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import ROOT, RESULTS, write_json  # noqa: E402

RT = Path(__file__).resolve().parent.parent


def load(name):
    return json.loads((RESULTS / f"{name}.json").read_text(encoding="utf-8"))["results"]


def scan_stability(results, backend_keys):
    """统计崩溃 / 超时 / 非零退出，返回结构化计数与明细。"""
    crashed, timed_out, nonzero = [], [], []
    for x in results:
        for plat in ("local", "remote"):
            side = x.get(plat) or {}
            for key in backend_keys:
                rec = side.get(key)
                if not rec:
                    continue
                if rec.get("crashed"):
                    crashed.append(f"{x['id']}/{plat}/{key}")
                if rec.get("timed_out"):
                    timed_out.append(f"{x['id']}/{plat}/{key}")
                if rec.get("exit") not in (0, 1, 2) and rec.get("exit") is not None:
                    nonzero.append(f"{x['id']}/{plat}/{key}:exit={rec.get('exit')}")
    return {"crashed": crashed, "timed_out": timed_out, "nonzero_odd_exit": nonzero}


def main():
    lang = load("lang")
    shell = load("shell")
    evidence = json.loads((RESULTS / "evidence.json").read_text(encoding="utf-8"))

    lang_count = dict(Counter(x["verdict"] for x in lang))
    by_group = defaultdict(Counter)
    for x in lang:
        by_group[x["group"]].update([x["verdict"]])
    shell_count = dict(Counter(x["verdict"] for x in shell))

    fails = [x for x in lang if x["verdict"] == "FAIL"] + \
            [{"id": x["id"], "group": "shell", "diff": x["diff"], "source": "shell",
              "local": x["local"], "remote": x["remote"]} for x in shell if x["verdict"] == "FAIL"]
    skips = [x for x in lang if x["verdict"] == "SKIP"]

    total = len(lang) + len(shell)
    n_fail = len(fails)
    verdict = "0 FAIL" if n_fail == 0 else f"{n_fail} FAIL"
    acceptance = ("PASS：0 FAIL，全量 lang 三后端 + shell 双端对照一致" if n_fail == 0
                  else "PAUSED：存在 FAIL，见第 5 节最小复现；首轮快照 results/INITIAL/ 保留")

    stab_lang = scan_stability(lang, ("run", "vm", "native"))
    stab_shell = scan_stability(shell, ("mynux", "ref"))
    raw_files = list((RESULTS / "raw").rglob("*"))
    raw_count = sum(1 for p in raw_files if p.is_file())

    report = {
        "meta": {
            "artifact": "Mynux 0.4.0 候选集成 release 独立对抗复测 redteam-040",
            "windows_binary": str(ROOT / ".work/integration-target/release/mynux.exe"),
            "remote_binary": "/home/kali/Mynux-Linux/.work/integration-target/release/mynux",
            "note": "仅复核集成 release 二进制；未修改生产源码/构建脚本/既有 tests/redteam-030 报告",
        },
        "version": evidence.get("version", {}),
        "acceptance": acceptance,
        "baseline": evidence["baseline"],
        "counts": {
            "lang": lang_count,
            "lang_by_group": {k: dict(v) for k, v in by_group.items()},
            "shell": shell_count,
            "total_cases": total,
            "lang_total": len(lang),
            "shell_total": len(shell),
        },
        "perf": evidence["perf"],
        "stability": {
            "lang": stab_lang,
            "shell": stab_shell,
            "raw_record_count": raw_count,
        },
        "fails": fails,
        "skips": [{"id": x["id"], "group": x["group"], "family": x["family"],
                   "note": x["note"], "skip_reason": x["skip_reason"]} for x in skips],
        "verdict": verdict,
    }
    write_json(RESULTS / "REPORT.json", report)

    # ---- Markdown ----
    md = []
    md.append("# Mynux 0.4.0 候选集成 release 独立对抗复测报告（redteam-040）\n")
    md.append(f"**结论：{verdict}**（lang {lang_count}，shell {shell_count}；用例总数 {total}）")
    md.append("")
    md.append(f"> **验收状态：{acceptance}**")
    md.append("> 首轮（修复前）快照见 `results/INITIAL/`，交接与复跑步骤见 `HANDOFF.md`。\n")

    md.append("## 1. 复核对象与基线")
    md.append(f"- Windows：`{ROOT}\\.work\\integration-target\\release\\mynux.exe`")
    md.append("- Kali：`/home/kali/Mynux-Linux/.work/integration-target/release/mynux`")
    md.append(f"- 本地版本：`{evidence.get('version', {}).get('local', '')}`")
    md.append(f"- 远端版本：`{evidence.get('version', {}).get('remote', '')}`")
    b = evidence["baseline"]
    md.append(f"- 本地 `mynux test`：通过 {b['local']['summary']['passed']}，失败 "
              f"{b['local']['summary']['failed']}，跳过 {b['local']['summary']['skipped']}，exit={b['local']['exit']}")
    md.append(f"- 远端 `mynux test`：通过 {b['remote']['summary']['passed']}，失败 "
              f"{b['remote']['summary']['failed']}，跳过 {b['remote']['summary']['skipped']}，exit={b['remote']['exit']}\n")

    md.append("## 2. 复测计数")
    md.append(f"- lang（run/vm/native 三后端对照，双端）：{lang_count}")
    for g, c in by_group.items():
        md.append(f"  - {g}: {dict(c)}")
    md.append(f"- shell（mynux vs ash/dash，双端）：{shell_count}\n")

    md.append("## 3. 攻击面覆盖")
    md.append("- native：`mynux native` 真实 Cranelift JIT（AST→VmProgram→机器码）与 Unsupported 回退 run；对照 run/vm 退出码与 stdout。")
    md.append("- 控制流：嵌套 if/while/回边、CmpBranch 跳转、递归/互递归、顶层惰性块。")
    md.append("- 守卫：Int/Bool/Text 参数与返回类型 guard、局部变型遮蔽、Text 相等、Bool 算术、i64 MIN/-1、除零/模零、main 入口返回类型。")
    md.append("- GC 活跃根：循环 List/Map/Object、闭包、异常路径、循环内重复分配、深递归。")
    md.append("- shell：命令层零改写、引号/argv、FD 重定向、环境前缀、状态码。\n")

    md.append("## 4. perf 双后端合法 JSON")
    for plat, label in (("local", "Windows"), ("remote", "Kali")):
        for be, v in evidence["perf"][plat].items():
            md.append(f"- {label} `{be}`：合法 JSON={v['valid_json']}，algorithm={v['algorithm']}，"
                      f"result={v['result']}，ok={v['ok']}，checksum={v['checksum']}，samples={v['samples']}，"
                      f"median={v['median_ms']}ms，exit={v['exit']}")
    md.append("")

    md.append("## 5. 失败项（最小复现）")
    if not fails:
        md.append("- 无 FAIL。")
    else:
        md.append("| ID | 组 | 本地 run stdout | 本地 native stdout | native exit | 差异 | 源文件 |")
        md.append("|---|---|---|---|---|---|---|")
        for x in fails:
            run_std = (x.get("local") or {}).get("run", {}).get("stdout", "")
            nat_std = (x.get("local") or {}).get("native", {}).get("stdout", "")
            nat_exit = (x.get("local") or {}).get("native", {}).get("exit", "")
            src = x.get("source_file", "shell")
            md.append(f"| {x['id']} | {x['group']} | `{run_std}` | `{nat_std}` | {nat_exit} | "
                      f"{'; '.join(x['diff'])} | `{src}` |")
        md.append("")
        md.append("### 5.1 复现命令")
        for x in fails:
            md.append(f"- `mynux native <{x.get('source_file', x['id'] + '.mynux')}>`（同时对照 `run`/`vm`，本地与 Kali 双端）")
    md.append("")

    md.append("## 6. VM 子集外单列 SKIP（不计失败）")
    for x in skips:
        note = f"；{x['note']}" if x.get("note") and x["note"] != x["skip_reason"] else ""
        md.append(f"- {x['id']}（{x['group']}/{x['family']}）：{x['skip_reason']}{note}")
    md.append("")

    md.append("## 7. 稳定性与原始记录")
    md.append(f"- 原始进程记录数：**{raw_count}**（`results/raw/`，含本地/远端 × run/vm/native 或 mynux/ref）")
    md.append(f"- lang 崩溃：{len(stab_lang['crashed'])}；超时：{len(stab_lang['timed_out'])}；"
              f"异常退出码：{stab_lang['nonzero_odd_exit']}")
    md.append(f"- shell 崩溃：{len(stab_shell['crashed'])}；超时：{len(stab_shell['timed_out'])}；"
              f"异常退出码：{stab_shell['nonzero_odd_exit']}")
    if stab_lang["crashed"]:
        md.append(f"- lang 崩溃明细：{stab_lang['crashed']}")
    if stab_lang["timed_out"]:
        md.append(f"- lang 超时明细：{stab_lang['timed_out']}")
    md.append("")

    md.append("## 8. 产物路径（绝对路径）")
    md.append(f"- 报告 Markdown：`{RESULTS / 'REPORT.md'}`")
    md.append(f"- 报告 JSON：`{RESULTS / 'REPORT.json'}`")
    md.append(f"- lang 结果：`{RESULTS / 'lang.json'}`")
    md.append(f"- shell 结果：`{RESULTS / 'shell.json'}`")
    md.append(f"- 基线/perf/版本证据：`{RESULTS / 'evidence.json'}`")
    md.append(f"- 原始进程记录：`{RESULTS / 'raw'}`")
    md.append(f"- 首轮快照（只读保留）：`{RESULTS / 'INITIAL'}`")
    md.append(f"- 用例目录：`{RT / 'cases'}`")

    (RESULTS / "REPORT.md").write_text("\n".join(md), encoding="utf-8")
    print("verdict:", report["verdict"])
    print("counts:", report["counts"])
    print("stability:", report["stability"]["lang"]["crashed"],
          report["stability"]["lang"]["timed_out"], "raw=", raw_count)


if __name__ == "__main__":
    main()
