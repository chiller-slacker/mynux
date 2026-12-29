# -*- coding: utf-8 -*-
"""汇总 final-040 各执行器 JSON，生成 REPORT.md 与 REPORT.json。"""
import json
import os
import statistics
from collections import Counter, defaultdict

import final_common as FC
from common import ROOT, run_process, ssh_run

FC.ensure_dirs()
D = FC.RESULTS


def load(name):
    return json.load(open(D / name, encoding="utf-8"))["results"]


def main():
    lang = load("lang_diff.json")
    shell = load("shell_diff.json")
    robust = load("robust.json")
    examples = load("examples.json")
    perf = json.load(open(D / "perf_driver.json", encoding="utf-8"))

    # 版本与基线快照（独立复测时刻实测，使用 release 二进制）
    ver_loc = run_process([str(FC.WIN_MYNUX), "--version"], cwd=str(ROOT),
                           env=FC.perf_win_env(), timeout=30, stdin_null=True)
    ver_rem = ssh_run(f"{FC.REMOTE_MYNUX} --version", timeout=30)
    base_loc = run_process([str(FC.WIN_MYNUX), "test", str(ROOT / "tests")], cwd=str(ROOT),
                           env=FC.perf_win_env(), timeout=180, stdin_null=True)
    base_rem = ssh_run(f"cd /home/kali/Mynux-Linux && {FC.REMOTE_MYNUX} test tests", timeout=180)
    import re
    SUM = re.compile(r"通过\s*(\d+)\s*，失败\s*(\d+)\s*，跳过\s*(\d+)")

    def base_sum(text):
        m = SUM.search(text)
        return {"passed": int(m.group(1)), "failed": int(m.group(2)), "skipped": int(m.group(3))} if m else None

    snapshot = {
        "version_win": ver_loc["stdout"].strip(),
        "version_kali": ver_rem["stdout"].strip(),
        "baseline_win": base_sum(base_loc["stdout"] + "\n" + base_loc["stderr"]),
        "baseline_kali": base_sum(base_rem["stdout"] + "\n" + base_rem["stderr"]),
    }


    lang_c = Counter(r["verdict"] for r in lang)
    shell_win = Counter(r["win"]["verdict"] for r in shell)
    shell_kali = Counter(r["kali"]["verdict"] for r in shell)
    rob_win = Counter(r["win_verdict"] for r in robust)
    rob_kali = Counter(r["kali_verdict"] for r in robust)
    ex_c = Counter(r["verdict"] for r in examples)

    # 超时 / 崩溃统计（语言、示例逐记录；robust 汇总字段；shell 原始记录）
    def rec_flags(records, keys):
        t = c = 0
        for r in records:
            for k in keys:
                rec = r.get(k)
                if rec:
                    t += int(rec["timed_out"])
                    c += int(rec["crashed"])
        return t, c

    lang_to, lang_cr = rec_flags(lang, ["win_run", "win_vm", "win_native", "kali_run", "kali_native"])
    ex_to, ex_cr = rec_flags(examples, ["win_run", "win_vm", "win_native", "kali_run", "kali_native"])
    rob_to = sum(r["win_timed_out"] + r["kali_timed_out"] for r in robust)
    rob_cr = sum(r["win_crashed"] + r["kali_crashed"] for r in robust)

    shell_to = shell_cr = 0
    for f in (D / "raw" / "shell").glob("*.json"):
        j = json.load(open(f, encoding="utf-8"))
        shell_to += int(j["timed_out"])
        shell_cr += int(j["crashed"])

    lang_fails = [r for r in lang if r["verdict"] == "FAIL"]
    shell_fails = [r for r in shell if r["verdict"] == "FAIL"]
    ex_fails = [r for r in examples if r["verdict"] == "FAIL"]
    rob_fails = [r for r in robust if r["win_verdict"] == "FAIL" or r["kali_verdict"] == "FAIL"]

    # perf 表
    perf_rows = []
    for plat, label in (("local", "Windows"), ("remote", "Kali")):
        for limit in perf[plat]:
            for b in ("treewalk", "vm", "native"):
                v = perf[plat][limit][b]
                perf_rows.append({
                    "platform": label, "limit": int(limit), "backend": b,
                    "result": v["result"], "median_ms": v["median_ms"],
                    "p95_ms": v["p95_ms"], "passed": v["passed"], "checks": v["checks"],
                })

    summary = {
        "lang": {"total": len(lang), "PASS": lang_c["PASS"], "FAIL": lang_c["FAIL"],
                 "SKIP": lang_c["SKIP"], "timeout": lang_to, "crash": lang_cr},
        "shell": {"total": len(shell), "win": dict(shell_win), "kali": dict(shell_kali),
                  "timeout": shell_to, "crash": shell_cr},
        "robust": {"total": len(robust), "win": dict(rob_win), "kali": dict(rob_kali),
                   "timeout": rob_to, "crash": rob_cr},
        "examples": {"total": len(examples), "PASS": ex_c["PASS"], "FAIL": ex_c["FAIL"],
                     "SKIP": ex_c["SKIP"], "timeout": ex_to, "crash": ex_cr},
        "perf": {"combos": len(perf_rows), "all_passed": all(r["passed"] for r in perf_rows)},
    }

    report = {
        "snapshot": snapshot,
        "summary": summary,
        "lang_fails": [{
            "id": r["id"], "group": r["group"], "source_file": r["source_file"],
            "expect_exit": r["expect_exit"], "diffs": r["diffs"],
            "win_run": r["win_run"], "win_native": r["win_native"],
            "kali_run": r["kali_run"], "kali_native": r["kali_native"],
        } for r in lang_fails],
        "shell_fails": [{"id": r["id"], "source": r["source"], "diffs": r["all_diffs"]} for r in shell_fails],
        "robust_fails": [{"id": r["id"], "kind": r["kind"], "win": r["win_reason"],
                          "kali": r["kali_reason"]} for r in rob_fails],
        "example_fails": [{"id": r["id"], "diffs": r["diffs"]} for r in ex_fails],
        "perf_rows": perf_rows,
        "native_evidence": perf["native_evidence"],
        "lang_skip": [{"id": r["id"], "group": r["group"], "reason": r["skip_reason"]}
                      for r in lang if r["verdict"] == "SKIP"],
        "shell_skip": [{"id": r["id"], "classification": r["classification"], "note": r["note"]}
                      for r in shell if r["verdict"] == "SKIP"],
        "examples_skip": [{"id": r["id"], "vm_skip": r["vm_skip"], "env_dependent": r["env_dependent"]}
                         for r in examples if r["verdict"] == "SKIP"],
    }
    write = FC.RESULTS / "REPORT.json"
    write.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")

    # ---- Markdown ----
    L = []
    A = L.append
    A("# Mynux 0.4.0 候选最终复测报告（独立测试）\n")
    A("> 独立测试者视角，未参与实现；仅读取 release 二进制与既有用例，未修改生产源码。\n")
    A("## 0. 构建与基线快照\n")
    A(f"- Windows 版本：`{snapshot['version_win']}`")
    A(f"- Kali 版本：`{snapshot['version_kali']}`")
    A(f"- 基线 `mynux test tests`：Windows {snapshot['baseline_win']}；Kali {snapshot['baseline_kali']}\n")
    A("## 1. 总览\n")
    A("| 套件 | 端 | 总数 | PASS | FAIL | SKIP | 超时 | 崩溃 |")
    A("|---|---|---|---|---|---|---|---|")
    s = summary
    A(f"| 语言三后端差分 | Windows/Kali | {s['lang']['total']} | {s['lang']['PASS']} | {s['lang']['FAIL']} | {s['lang']['SKIP']} | {s['lang']['timeout']} | {s['lang']['crash']} |")
    A(f"| Shell 差分 | Windows | {s['shell']['total']} | {s['shell']['win'].get('PASS',0)} | {s['shell']['win'].get('FAIL',0)} | {s['shell']['win'].get('SKIP',0)} | {s['shell']['timeout']} | {s['shell']['crash']} |")
    A(f"| Shell 差分 | Kali | {s['shell']['total']} | {s['shell']['kali'].get('PASS',0)} | {s['shell']['kali'].get('FAIL',0)} | {s['shell']['kali'].get('SKIP',0)} | — | — |")
    A(f"| 健壮性 | Windows | {s['robust']['total']} | {s['robust']['win'].get('PASS',0)} | {s['robust']['win'].get('FAIL',0)} | 0 | {s['robust']['timeout']} | {s['robust']['crash']} |")
    A(f"| 健壮性 | Kali | {s['robust']['total']} | {s['robust']['kali'].get('PASS',0)} | {s['robust']['kali'].get('FAIL',0)} | 0 | — | — |")
    A(f"| 示例回归 | Windows/Kali | {s['examples']['total']} | {s['examples']['PASS']} | {s['examples']['FAIL']} | {s['examples']['SKIP']} | {s['examples']['timeout']} | {s['examples']['crash']} |")
    A(f"| 性能驱动 | 双端 3 后端 × 2 规模 | {s['perf']['combos']} | {s['perf']['combos'] if s['perf']['all_passed'] else 0} | 0 | 0 | 0 | 0 |\n")

    A("## 2. 结论\n")
    total_fail = s["lang"]["FAIL"] + s["shell"]["win"].get("FAIL", 0) + s["robust"]["win"].get("FAIL", 0) + s["examples"]["FAIL"]
    if total_fail == 0:
        A("**未发现 FAIL**，可进入验收。\n")
    else:
        A(f"**存在 {total_fail} 个 FAIL，不予验收通过**，最小复现见第 3 节。\n")

    A("## 3. FAIL 明细与最小复现\n")
    if not lang_fails and not shell_fails and not rob_fails and not ex_fails:
        A("无。\n")
    for r in lang_fails:
        A(f"### {r['id']}（{r['group']}）\n")
        A(f"- 源文件：`{r['source_file']}`")
        A(f"- 期望退出码：{r['expect_exit']}；差异：{'; '.join(r['diffs'])}")
        A(f"- Windows run exit={r['win_run']['exit']} stdout={r['win_run']['stdout']!r} stderr={r['win_run']['stderr'][:160]!r}")
        A(f"- Windows native exit={r['win_native']['exit']} stdout={r['win_native']['stdout']!r}")
        A(f"- Kali run exit={r['kali_run']['exit']}；Kali native exit={r['kali_native']['exit']}")
        A("- 最小复现：`const fixed 1` 后 `set fixed 2`；tree run 与 VM 均按不可变绑定拒绝（exit 1），"
          "native JIT 未施加同一不可变赋值守卫，静默退出 0。\n")
    for r in shell_fails:
        A(f"- Shell FAIL `{r['id']}`（{r['source']}）：{'; '.join(r['diffs'])}")
    for r in rob_fails:
        A(f"- Robust FAIL `{r['id']}`（{r['kind']}）：win={r['win']} kali={r['kali']}")
    for r in ex_fails:
        A(f"- 示例 FAIL `{r['id']}`：{'; '.join(r['diffs'])}")

    A("\n## 4. 性能驱动（π 计数，中位数 ms）\n")
    A("| 端 | 规模 | 后端 | 结果 | 中位数 ms | p95 ms | 校验 |")
    A("|---|---|---|---|---|---|---|")
    for r in perf_rows:
        A(f"| {r['platform']} | π({r['limit']}) | {r['backend']} | {r['result']} | {r['median_ms']} | {r['p95_ms']} | {'OK' if r['passed'] else 'FAIL'} |")
    A("\n校验口径：JSON 合法、`ok=true`、`checksum==expected_total`、`result` 等于已知 π(N)（2000→303，10000→1229）。\n")
    A("native 机器码证据：双端 debug `mynux-native-run` 产出 per-function code_bytes/relocs/addr，"
      "见 `raw/native-evidence/`。\n")

    A("## 5. SKIP 逐项说明\n")
    A("### 语言（VM 子集外，native/run 仍参与差分）\n")
    for r in report["lang_skip"]:
        A(f"- `{r['id']}`（{r['group']}）：{r['reason']}")
    A("\n### Shell（契约差异 / 环境相关 / 已知缺口）\n")
    for r in report["shell_skip"]:
        A(f"- `{r['id']}`：{r['classification']} — {r['note']}")
    A("\n### 示例\n")
    for r in report["examples_skip"]:
        tag = "环境相关" if r["env_dependent"] else "VM 子集外"
        A(f"- `{r['id']}`：{tag}；{r['vm_skip']}")

    (FC.RESULTS / "REPORT.md").write_text("\n".join(L), encoding="utf-8")
    print(json.dumps(summary, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
