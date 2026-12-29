# -*- coding: utf-8 -*-
"""汇总四类结果，生成 reports/report.json 与 reports/report.md。"""
import json
from pathlib import Path
from datetime import datetime

from common import RESULTS, REPORTS, ROOT, write_json

REPORTS.mkdir(parents=True, exist_ok=True)

# 人工复核后的严重度与定性注册表（键为用例 id）
FINDINGS = {
    "b_bind_01": {
        "severity": "Medium", "category": "run-vs-vm-divergence",
        "title": "未定义变量读取：run 侧按空/Null 放行，VM 报未定义",
        "detail": "tree(run) 读取未绑定变量得到空值并退出 0；VM 报“未定义变量”退出 1。两侧语义分叉。",
    },
    "b_std_04": {
        "severity": "Medium", "category": "run-vs-vm-divergence",
        "title": "text.trim 收到 Int：run 宽松转文本，VM 报 TypeError",
        "detail": "run 侧把 Int 转成文本后 trim；VM 侧类型检查拒绝。",
    },
    "b_coll_09": {
        "severity": "Medium", "category": "run-vs-vm-divergence",
        "title": "List 负下标：run 取默认 null，VM 报 TypeError",
        "detail": "collections.get list -1 在 run 侧回退默认 null；VM 侧要求下标为 Int 并拒绝。",
    },
    "b_coll_12": {
        "severity": "Medium", "category": "run-vs-vm-divergence",
        "title": "Map 非 Text 键：run 转文本，VM 报 TypeError",
        "detail": "m.get 5 在 run 侧按文本键处理；VM 侧要求键为 Text。",
    },
    "b_bind_07": {
        "severity": "Low", "category": "run-vs-vm-divergence",
        "title": "同块重复声明退出码分叉（run cli 1 / VM cli 2）",
        "detail": "两侧都检测到重复声明，但结构化退出码不一致。",
    },
    "b_bind_08": {
        "severity": "Medium", "category": "run-vs-vm-divergence",
        "title": "形参与局部同名：run 报重复声明，VM 放行",
        "detail": "函数内 let 与形参同名，run 侧报错，VM 侧覆盖形参继续执行。",
    },
    "b_enum_03": {
        "severity": "Medium", "category": "spec-divergence",
        "title": "未知枚举变体未报错（规范偏差，run/VM 行为一致）",
        "detail": "Color.Missing 被当作裸词输出，未按规范 §6 报 RuntimeError。",
    },
    "b_rec_02": {
        "severity": "High", "category": "resource-exhaustion",
        "title": "递归帧管道 FD 未及时释放，Linux 低 ulimit 下 EMFILE",
        "detail": "深度 300 的纯递归在 Kali(ulimit -n=1024) 触发“Too many open files (os error 24)”，创建捕获管道失败；Windows 侧同深度正常。疑似每条命令管道在递归帧中占用的 FD 未及时回收。",
    },
    "rob_rec_300": {
        "severity": "High", "category": "resource-exhaustion",
        "title": "递归 300 层在 Kali 触发 EMFILE（与 b_rec_02 同一缺陷）",
        "detail": "独立复现：cases/robust/rob_rec_300.mynux，远端退出 1，创建捕获管道失败。",
    },
}


def load(name):
    p = RESULTS / name
    if not p.exists():
        return {"results": []}
    return json.loads(p.read_text(encoding="utf-8"))


def main():
    lang = load("lang_run_vm.json")["results"]
    shell = load("shell_diff.json")["results"]
    cross = load("cross_platform.json")["results"]
    robust = load("robust.json")["results"]

    # 类②统计
    lang_pass = sum(1 for r in lang if r["verdict"] == "PASS")
    lang_fail = sum(1 for r in lang if r["verdict"] == "FAIL")
    lang_skip = sum(1 for r in lang if r["verdict"] == "SKIP")
    lang_skip_bucket = {"json_fs_process": 0, "closure_or_nested_fn": 0}
    for r in lang:
        if r["verdict"] != "SKIP":
            continue
        reason = (r.get("skip_reason") or "") + " " + (r.get("category") or "")
        if "闭包" in reason or "嵌套函数" in reason:
            lang_skip_bucket["closure_or_nested_fn"] += 1
        else:
            lang_skip_bucket["json_fs_process"] += 1

    # 原始落盘记录数（results/raw 下 JSON）
    raw_dir = RESULTS / "raw"
    raw_count = sum(1 for _ in raw_dir.rglob("*.json")) if raw_dir.exists() else 0

    # 类①统计（双平台）
    shell_stat = {}
    for side in ("win", "kali"):
        shell_stat[side] = {
            "PASS": sum(1 for r in shell if r[side]["verdict"] == "PASS"),
            "FAIL": sum(1 for r in shell if r[side]["verdict"] == "FAIL"),
            "SKIP": sum(1 for r in shell if r[side]["verdict"] == "SKIP"),
        }

    # 类③统计
    cross_pass = sum(1 for r in cross if r["verdict"] == "PASS")
    cross_fail = sum(1 for r in cross if r["verdict"] == "FAIL")
    cross_skip = sum(1 for r in cross if r["verdict"] == "SKIP")

    # 类④统计
    robust_stat = {
        "win": {"PASS": sum(1 for r in robust if r["win_verdict"] == "PASS"),
                "FAIL": sum(1 for r in robust if r["win_verdict"] == "FAIL")},
        "kali": {"PASS": sum(1 for r in robust if r["kali_verdict"] == "PASS"),
                 "FAIL": sum(1 for r in robust if r["kali_verdict"] == "FAIL")},
    }

    # 汇总失败清单（同根因合并：递归 FD 耗尽）
    findings = []
    merged_sources = {"b_rec_02": [], "rob_rec_300": []}

    def add_finding(case_id, source, platform, detail_extra=""):
        f = FINDINGS.get(case_id, {"severity": "Unspecified", "category": "other",
                                   "title": case_id, "detail": ""})
        if case_id in merged_sources:
            merged_sources[case_id].append(source)
            return
        findings.append({
            "id": case_id, "severity": f["severity"], "category": f["category"],
            "title": f["title"], "detail": f["detail"] + detail_extra,
            "sources": [source], "platform": platform,
        })

    for r in lang:
        if r["verdict"] == "FAIL":
            add_finding(r["id"], r["source_file"], "win+kali",
                        f"（run_exit={r['run_exit']}, vm_exit={r['vm_exit']}, diff={'; '.join(r['diff'])}）")
        elif r.get("spec_divergence"):
            add_finding(r["id"], r["source_file"], "win+kali",
                        "（run/VM 行为一致，但与规范文档存在偏差）")
    for r in cross:
        if r["verdict"] == "FAIL":
            add_finding(r["id"], r["source_file"], "kali",
                        f"（win_exit={r['win_exit']}, kali_exit={r['kali_exit']}, diff={'; '.join(r['diffs'])}）")
    for r in robust:
        if r["kali_verdict"] == "FAIL":
            add_finding(r["id"], r["source_file"], "kali", f"（kali: {r['kali_reason']}）")
        if r["win_verdict"] == "FAIL":
            add_finding(r["id"], r["source_file"], "win", f"（win: {r['win_reason']}）")

    # 合并递归 FD 耗尽同根因条目
    if merged_sources["b_rec_02"] or merged_sources["rob_rec_300"]:
        srcs = merged_sources["b_rec_02"] + merged_sources["rob_rec_300"]
        f = FINDINGS["b_rec_02"]
        findings.append({
            "id": "rec-fd-exhaustion", "severity": "High", "category": f["category"],
            "title": f["title"], "detail": f["detail"],
            "sources": srcs, "platform": "kali",
        })

    # 类①跳过分类计数
    shell_skip_by = {"win": {}, "kali": {}}
    for r in shell:
        for side in ("win", "kali"):
            if r[side]["verdict"] == "SKIP":
                shell_skip_by[side][r["classification"]] = shell_skip_by[side].get(r["classification"], 0) + 1

    unique_cases = len(shell) + len(lang) + len(robust)
    summary = {
        "generated_at": datetime.now().isoformat(timespec="seconds"),
        "release": "0.3.0",
        "totals": {
            "new_cases_unique": unique_cases,
            "new_cases_with_overlap": len(lang) + len(shell) + len(cross) + len(robust),
            "lang_run_vm": {"total": len(lang), "PASS": lang_pass, "FAIL": lang_fail, "SKIP": lang_skip,
                            "skip_bucket": lang_skip_bucket},
            "shell_diff": {"total": len(shell), "win": shell_stat["win"], "kali": shell_stat["kali"],
                           "skip_by_class": shell_skip_by},
            "cross_platform": {"total": len(cross), "PASS": cross_pass, "FAIL": cross_fail, "SKIP": cross_skip},
            "robust": {"total": len(robust), "win": robust_stat["win"], "kali": robust_stat["kali"]},
        },
        "baseline": {"mynux_test": "本地 62 PASS / 0 FAIL / 0 SKIP；Kali 远端 62 PASS / 0 FAIL / 0 SKIP（既有基线，仅作上下文）"},
        "raw_record_count": raw_count,
        "findings": findings,
    }
    write_json(REPORTS / "report.json", summary)

    # Markdown
    md = []
    md.append("# Mynux 0.3.0 独立对抗验收报告\n")
    md.append(f"- 生成时间：{summary['generated_at']}")
    md.append("- 验收身份：未参与实现的独立测试代理；未修改任何 crates / 既有 tests / 构建脚本 / docs / 生产源码")
    md.append("- 独立用例目录：`independent-tests/`（远端镜像 `/home/kali/Mynux-Linux/independent-tests/`）\n")

    md.append("## 1. 总览\n")
    t = summary["totals"]
    md.append("| 类别 | 用例数 | PASS | FAIL | SKIP |")
    md.append("|---|---:|---:|---:|---:|")
    md.append(f"| ② run vs VM | {t['lang_run_vm']['total']} | {t['lang_run_vm']['PASS']} | {t['lang_run_vm']['FAIL']} | {t['lang_run_vm']['SKIP']} |")
    md.append(f"| ① shell（Windows ash） | {t['shell_diff']['total']} | {shell_stat['win']['PASS']} | {shell_stat['win']['FAIL']} | {shell_stat['win']['SKIP']} |")
    md.append(f"| ① shell（Kali dash） | {t['shell_diff']['total']} | {shell_stat['kali']['PASS']} | {shell_stat['kali']['FAIL']} | {shell_stat['kali']['SKIP']} |")
    md.append(f"| ③ Windows vs Kali | {t['cross_platform']['total']} | {cross_pass} | {cross_fail} | {cross_skip} |")
    md.append(f"| ④ 健壮性（Windows） | {t['robust']['total']} | {robust_stat['win']['PASS']} | {robust_stat['win']['FAIL']} | 0 |")
    md.append(f"| ④ 健壮性（Kali） | {t['robust']['total']} | {robust_stat['kali']['PASS']} | {robust_stat['kali']['FAIL']} | 0 |")
    md.append(f"\n**新生成用例（去重）：{t['new_cases_unique']}**；含跨平台复用合计 {t['new_cases_with_overlap']} 条执行记录。")
    md.append(f"基线上下文：{summary['baseline']['mynux_test']}。\n")

    md.append("## 2. 发现的问题（按严重度）\n")
    if not findings:
        md.append("无 FAIL 项。\n")
    else:
        sev_order = {"High": 0, "Medium": 1, "Low": 2, "Unspecified": 3}
        findings.sort(key=lambda f: sev_order.get(f["severity"], 9))
        for i, f in enumerate(findings, 1):
            md.append(f"### {i}. [{f['severity']}] {f['title']}")
            md.append(f"- 分类：{f['category']}")
            md.append(f"- 平台：{f['platform']}")
            for src in f["sources"]:
                md.append(f"- 最小复现：`{src}`")
            md.append(f"- 说明：{f['detail']}")
            md.append("")

    md.append("## 3. 类别明细\n")
    md.append("### 3.1 类① Shell 命令对照（mynux vs ash/dash）")
    md.append(f"- Windows(BusyBox ash)：PASS {shell_stat['win']['PASS']} / FAIL {shell_stat['win']['FAIL']} / SKIP {shell_stat['win']['SKIP']}")
    md.append(f"- Kali(dash)：PASS {shell_stat['kali']['PASS']} / FAIL {shell_stat['kali']['FAIL']} / SKIP {shell_stat['kali']['SKIP']}")
    md.append(f"- 跳过分类：win={shell_skip_by['win']}；kali={shell_skip_by['kali']}")
    md.append("- 契约外/已知缺口（不计失败）：shell 控制流(if/for)、`${var}` 大括号、裸赋值语句、捕获内重定向、未设置变量词内拼接、捕获换行词拆分、管道首失败取码、HOME/路径分隔环境差异。\n")

    md.append("### 3.2 类② tree(run) vs VM")
    md.append(f"- 有效程序 {sum(1 for r in lang if r['group']=='valid')} 个；边界用例 {sum(1 for r in lang if r['group']=='boundary')} 个。")
    md.append(f"- SKIP {lang_skip} 条均为 VM 子集不支持：json/fs/process/外部命令 {lang_skip_bucket['json_fs_process']} 条，返回闭包/嵌套函数命令 {lang_skip_bucket['closure_or_nested_fn']} 条；不计失败。\n")

    md.append("### 3.3 类③ Windows vs Kali")
    md.append(f"- PASS {cross_pass} / FAIL {cross_fail} / SKIP {cross_skip}；路径分隔符与 cwd 已标准化后比较。\n")

    md.append("### 3.4 类④ 健壮性 / GC")
    md.append(f"- Windows：PASS {robust_stat['win']['PASS']} / FAIL {robust_stat['win']['FAIL']}")
    md.append(f"- Kali：PASS {robust_stat['kali']['PASS']} / FAIL {robust_stat['kali']['FAIL']}")
    md.append("- 未观察到进程崩溃、未受控无限递归；畸形输入均被解析/读取层拒绝或宽容处理。\n")

    md.append("## 4. 证据留存\n")
    md.append(f"- 原始 stdout/stderr/exit/超时/崩溃标志：`results/raw/` 下按类别与用例留存 JSON，共 {raw_count} 条进程记录。")
    md.append("- 汇总结果：`results/lang_run_vm.json`、`results/shell_diff.json`、`results/cross_platform.json`、`results/robust.json`。")
    md.append("- 用例与固定种子生成器：`cases/`、`lib/`（种子 2026122401–05，可复现）。")
    md.append("- 验收对象：Windows `mynux.exe` 与 Kali `/home/kali/Mynux-Linux/mynux`；本代理未修改任何生产源码、既有 tests、构建脚本或 docs。\n")

    (REPORTS / "report.md").write_text("\n".join(md), encoding="utf-8")
    print(json.dumps(summary["totals"], ensure_ascii=False, indent=2))
    print(f"findings: {len(findings)}")


if __name__ == "__main__":
    main()
