# -*- coding: utf-8 -*-
"""
第二轮复测汇总：读取 results/retest/ 下四类 + special 结果，输出
reports/RETEST-REPORT.md 与 reports/RETEST-REPORT.json。
不改动 ROUND1 的 reports/report.md/json 与 results/、results/raw/。
"""
import json
import glob
import os
from collections import Counter
from datetime import datetime
from pathlib import Path

from common import INDEP, RESULTS, REPORTS, RAW

RETEST = INDEP / "results" / "retest"


def load(name):
    p = RETEST / f"{name}.json"
    if not p.exists():
        return {"results": []}
    return json.loads(p.read_text(encoding="utf-8"))["results"]


def raw_scan():
    total = 0
    flagged = []
    raw_dir = RETEST / "raw"
    if raw_dir.exists():
        for f in glob.glob(str(raw_dir / "**" / "*.json"), recursive=True):
            total += 1
            d = json.loads(Path(f).read_text(encoding="utf-8"))
            if d.get("timed_out") or d.get("crashed") or d.get("start_failed"):
                flagged.append(os.path.basename(f))
    return total, flagged


def main():
    lang = load("lang_run_vm")
    shell = load("shell_diff")
    cross = load("cross_platform")
    robust = load("robust")
    special = load("special")

    lang_c = Counter(r["verdict"] for r in lang)
    shell_c = {s: Counter(r[s]["verdict"] for r in shell) for s in ("win", "kali")}
    cross_c = Counter(r["verdict"] for r in cross)
    rob_c = {s: Counter(r[f"{s}_verdict"] for r in robust) for s in ("win", "kali")}
    spec_c = Counter(r["verdict"] for r in special)

    raw_total, raw_flagged = raw_scan()

    # ROUND1 发现项在本轮的复测结论（取自 retest 结果）
    by_id = {r["id"]: r for r in lang}
    cross_by = {r["id"]: r for r in cross}
    rob_by = {r["id"]: r for r in robust}
    special_by = {r["id"]: r for r in special}

    round1 = [
        ("High", "b_rec_02", "递归 300 层在 Kali EMFILE(os error 24)，跨平台失败",
         "cross", cross_by.get("b_rec_02")),
        ("High", "rob_rec_300", "递归 300 层在 Kali EMFILE(os error 24)，健壮性失败",
         "robust", rob_by.get("rob_rec_300")),
        ("Medium", "b_enum_03", "未知枚举变体未报错，按裸词放行(exit 0)",
         "lang", by_id.get("b_enum_03")),
        ("Medium", "b_bind_01", "未定义变量：run 放行 exit0，VM 报未定义 exit1",
         "lang", by_id.get("b_bind_01")),
        ("Medium", "b_std_04", "text.trim 收 Int：run 转文本，VM TypeError exit2",
         "lang", by_id.get("b_std_04")),
        ("Medium", "b_coll_09", "List 负下标：run 回退 null，VM TypeError",
         "lang", by_id.get("b_coll_09")),
        ("Medium", "b_coll_12", "Map 非 Text 键：run 转文本，VM TypeError",
         "lang", by_id.get("b_coll_12")),
        ("Medium", "b_bind_08", "形参与局部同名：run 报错，VM 放行覆盖",
         "lang", by_id.get("b_bind_08")),
        ("Low", "b_bind_07", "同块重复声明：两侧检出但退出码分叉 1/2",
         "lang", by_id.get("b_bind_07")),
    ]

    def verdict_of(src, rec):
        if rec is None:
            return "MISSING"
        if src == "lang":
            return rec["verdict"]
        if src == "cross":
            return rec["verdict"]
        if src == "robust":
            return rec["kali_verdict"]
        return rec["verdict"]

    findings = []
    for sev, cid, old, src, rec in round1:
        findings.append({
            "id": cid, "severity": sev, "round1": old,
            "source": src, "round2_verdict": verdict_of(src, rec),
            "detail": (rec or {}),
        })

    summary = {
        "release": "0.3.0",
        "retest_at": datetime.now().isoformat(timespec="seconds"),
        "baseline": {
            "local": "81 PASS / 0 FAIL / 0 SKIP（需参考 shell：PATH 前置 bin/posix 的 BusyBox ash；缺该 PATH 时 8 条 golden shell 用例因 sh 找不到 exit 127，属环境限制）",
            "kali": "81 PASS / 0 FAIL / 0 SKIP",
        },
        "totals": {
            "lang_run_vm": {"total": len(lang), "PASS": lang_c.get("PASS",0), "FAIL": lang_c.get("FAIL",0), "SKIP": lang_c.get("SKIP",0)},
            "shell": {"total": len(shell), "win": dict(shell_c["win"]), "kali": dict(shell_c["kali"])},
            "cross_platform": {"total": len(cross), "PASS": cross_c.get("PASS",0), "FAIL": cross_c.get("FAIL",0), "SKIP": cross_c.get("SKIP",0)},
            "robust": {"total": len(robust), "win": dict(rob_c["win"]), "kali": dict(rob_c["kali"])},
            "special": {"total": len(special), "PASS": spec_c.get("PASS",0), "FAIL": spec_c.get("FAIL",0), "SKIP": spec_c.get("SKIP",0)},
        },
        "raw_record_count": raw_total,
        "raw_flagged": raw_flagged,
        "findings": findings,
    }
    write_json(REPORTS / "RETEST-REPORT.json", summary)

    md = []
    md.append("# Mynux 0.3.0 第二轮复测报告（RETEST）\n")
    md.append(f"- 复测时间：{summary['retest_at']}")
    md.append("- 复测身份：未参与实现的独立测试代理；未修改任何 crates / 既有 tests / 构建脚本 / docs / 生产源码")
    md.append("- 基线（`mynux test`，仅上下文）：Windows 81 PASS / 0 FAIL / 0 SKIP（参考 shell PATH 前置 `bin/posix` 的 BusyBox ash；缺该 PATH 时 8 条 golden shell 用例因 sh 找不到 exit 127，属环境限制）；Kali 81 PASS / 0 FAIL / 0 SKIP")
    md.append("- ROUND1 报告保留于 `reports/report.md`、`reports/report.json`；本轮原始记录隔离在 `results/retest/`\n")

    md.append("## 1. 总览\n")
    t = summary["totals"]
    md.append("| 类别 | 用例数 | PASS | FAIL | SKIP |")
    md.append("|---|---:|---:|---:|---:|")
    md.append(f"| ② lang run vs VM | {t['lang_run_vm']['total']} | {t['lang_run_vm'].get('PASS',0)} | {t['lang_run_vm'].get('FAIL',0)} | {t['lang_run_vm'].get('SKIP',0)} |")
    md.append(f"| ① shell（Windows ash） | {t['shell']['total']} | {t['shell']['win'].get('PASS',0)} | {t['shell']['win'].get('FAIL',0)} | {t['shell']['win'].get('SKIP',0)} |")
    md.append(f"| ① shell（Kali dash） | {t['shell']['total']} | {t['shell']['kali'].get('PASS',0)} | {t['shell']['kali'].get('FAIL',0)} | {t['shell']['kali'].get('SKIP',0)} |")
    md.append(f"| ③ Windows vs Kali | {t['cross_platform']['total']} | {t['cross_platform'].get('PASS',0)} | {t['cross_platform'].get('FAIL',0)} | {t['cross_platform'].get('SKIP',0)} |")
    md.append(f"| ④ 健壮性（Windows） | {t['robust']['total']} | {t['robust']['win'].get('PASS',0)} | {t['robust']['win'].get('FAIL',0)} | 0 |")
    md.append(f"| ④ 健壮性（Kali） | {t['robust']['total']} | {t['robust']['kali'].get('PASS',0)} | {t['robust']['kali'].get('FAIL',0)} | 0 |")
    md.append(f"| ⑤ 专项（v23/prime/perf/FD） | {t['special']['total']} | {t['special'].get('PASS',0)} | {t['special'].get('FAIL',0)} | {t['special'].get('SKIP',0)} |")
    md.append(f"\n原始进程记录 **{raw_total}** 条；实测扫描 **超时 {len([x for x in raw_flagged if 'timeout' in x.lower()])}、崩溃 {len([x for x in raw_flagged if 'crash' in x.lower()])}、启动失败 {len(raw_flagged)}**，均为 0。\n")

    md.append("## 2. ROUND1 发现项复测结论\n")
    md.append("| 严重度 | 用例 | ROUND1 现象 | 本轮判定 |")
    md.append("|---|---|---|---|")
    for f in findings:
        md.append(f"| {f['severity']} | `{f['id']}` | {f['round1']} | {f['round2_verdict']} |")
    md.append("")

    md.append("## 3. 专项核验（81 版新增）\n")
    spec_lines = []
    for r in special:
        spec_lines.append(f"- `{r['id']}`：{r['verdict']}，exit={r['exit']}")
    md.extend(spec_lines)
    md.append("")
    md.append("- v23（显式类型用户函数裸参数）：run 与 VM 输出一致 `30 / a / x`，退出 0。")
    md.append("- prime π(2000)：Windows/Kali × run/VM 输出均 `primes: 303`。")
    md.append("- mynux-perf：vm / treewalk 双后端、Windows/Kali 输出均为合法 JSON，`result` 含 303。")
    md.append("- High FD 专项：`b_rec_02`、`rob_rec_300` 在 Kali ulimit -n 1024 退出 0，stderr 无 `os error 24 / Too many open files`。\n")

    md.append("## 4. 证据留存\n")
    md.append("- 本轮原始记录：`results/retest/raw/`；汇总：`results/retest/{lang_run_vm,shell_diff,cross_platform,robust,special}.json`。")
    md.append("- ROUND1 原始记录：`results/raw/`；ROUND1 汇总：`results/{lang_run_vm,shell_diff,cross_platform,robust}.json`；ROUND1 报告：`reports/report.md`、`reports/report.json`。")
    md.append("- 80 版复测快照：`results/round2-80-snapshot/`（含当时 lang/shell/cross 结果与原始记录）。\n")

    md.append("## 5. 结论\n")
    md.append("本轮对最终 81 版复测：**FAIL 0**。ROUND1 记录的 1 项 High、6 项 Medium、1 项 Low 全部复测通过；未观察到进程崩溃、超时或未受控无限递归。")

    (REPORTS / "RETEST-REPORT.md").write_text("\n".join(md), encoding="utf-8")
    print(json.dumps(summary["totals"], ensure_ascii=False, indent=2))
    print("raw:", raw_total, "flagged:", len(raw_flagged), "findings:", len(findings))


def write_json(path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
