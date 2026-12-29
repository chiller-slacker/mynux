# -*- coding: utf-8 -*-
"""
类①生成器：原始 Linux 命令 / Shell 语义对照用例（固定种子）。
分类 classification：
  compare        — 契约内可对照，期望 mynux 与参考 sh 一致
  skip           — 超出 0.3 命令层契约的 shell 语法
  env-diff       — 平台环境差异（HOME、路径分隔符等），单独标注
  contract-diff  — mynux 按自身契约实现，与 shell 语义存在设计性差异
  known-gap      — 已记录的实现缺口（解析期拒绝），不计失败
"""
import random
import json
from pathlib import Path
from common import SEED_SHELL, CASES


def _case(cid, bucket, title, script, classification="compare", notes=""):
    return {
        "id": cid, "bucket": bucket, "title": title, "script": script,
        "classification": classification, "notes": notes,
    }


def build_shell_cases():
    rng = random.Random(SEED_SHELL)
    cases = []

    # 1) 0.3 保留关键字作为外部命令裸参数（零改写底线）
    cases.append(_case("kw_01", "keyword-literal", "保留关键字作为 printf 裸参数",
        "printf '%s\\n' interface enum type extends implements class function match try catch\n"))
    cases.append(_case("kw_02", "keyword-literal", "关键字与普通词混合 argv",
        "printf '<%s>\\n' red type blue extends green enum\n"))
    cases.append(_case("kw_03", "keyword-literal", "关键字作为选项值/词内片段",
        "printf '%s\\n' --type=interface x-enum-y a/b#c\n"))

    # 2) 引号 / argv 拆分
    cases.append(_case("quote_01", "quotes-argv", "双引号内空格不拆词",
        "printf '<%s>\\n' \"a b\" 'c d' plain\n"))
    cases.append(_case("quote_02", "quotes-argv", "单引号保留美元与反斜杠",
        "printf '<%s>\\n' '$HOME' 'a\\b' 'literal'\n"))
    cases.append(_case("quote_03", "quotes-argv", "相邻引号拼接",
        "printf '<%s>\\n' a\"\"b '' x 'pre''post'\n"))
    cases.append(_case("quote_04", "quotes-argv", "空字符串参数",
        "printf '<%s>\\n' '' \"\" keep\n"))
    cases.append(_case("quote_05", "quotes-argv", "转义引号与词内空格",
        "printf '<%s>\\n' a\\ b a\\\\b \"he said \\\"hi\\\"\"\n"))
    cases.append(_case("quote_06", "quotes-argv", "双引号内命令替换",
        "echo \"pre$(printf 'y z')post\"; echo $(printf 'x\\ny\\n')\n",
        "contract-diff", "捕获去尾换行后为单字符串；shell 按内部换行做词拆分，属契约设计差异"))

    # 3) 选项
    cases.append(_case("opt_01", "options", "短选项与等号选项",
        "printf '%s\\n' -l -a --color=never --prefix=xyz plain\n"))
    cases.append(_case("opt_02", "options", "-- 结束选项解析",
        "printf '%s\\n' -- -x -y -- -z\n"))
    cases.append(_case("opt_03", "options", "连字符开头的参数不是选项",
        "printf '%s\\n' -3.14 -0 -- -5\n"))

    # 4) 变量展开
    cases.append(_case("var_01", "variables", "未设置变量展开为空",
        "printf '<%s>\\n' $NO_SUCH_VAR_1 keep\n",
        "contract-diff", "未设置变量展开为空词：shell 丢弃空字段，mynux 保留一个空 argv，记录为设计性差异"))
    cases.append(_case("var_01b", "variables", "未设置变量在词内拼接",
        "printf '<%s>\\n' pre$NO_SUCH_VAR_2post\n",
        "contract-diff", "未设置变量在词内拼接的去词/保留行为两侧策略不同，记录为设计性差异"))
    cases.append(_case("var_02", "variables", "退出码变量 $?",
        "true; printf 't:%s\\n' $?; false; printf 'f:%s\\n' $?\n"))
    cases.append(_case("var_03", "variables", "环境变量前缀后只读子进程",
        "ZZ_MYNUX_PROBE=hello env | grep '^ZZ_MYNUX_PROBE='\n"))
    cases.append(_case("var_04", "variables", "变量在词中拼接（前缀仅作用于子进程）",
        "ZZ_MYNUX_W=world printf '<%s>\\n' hello$ZZ_MYNUX_W pre$ZZ_MYNUX_Wpost\n"))

    # 5) 通配符
    cases.append(_case("glob_01", "glob", "通配符匹配当前目录文件",
        "touch m_glob_a.rs m_glob_b.txt; printf '%s\\n' m_glob_*.rs\n"))
    cases.append(_case("glob_02", "glob", "引号内通配符不展开",
        "touch m_glob_c.rs; printf '%s\\n' 'm_glob_*.rs' \"m_glob_*\"\n"))
    cases.append(_case("glob_03", "glob", "无匹配通配符保留原模式",
        "printf '%s\\n' no_such_pattern_xyz*.rs\n"))
    cases.append(_case("glob_04", "glob", "字符类通配",
        "touch m_g1a m_g1b m_g1c 1; printf '<%s>\\n' [ab] [!a] ?\n"))

    # 6) 管道
    cases.append(_case("pipe_01", "pipes", "两阶段管道 sort | sed",
        "printf 'b\\na\\nc\\n' | sort | sed -n '2p'\n"))
    cases.append(_case("pipe_02", "pipes", "三阶段管道",
        "printf '3\\n1\\n2\\n' | sort | head -2 | wc -l\n"))
    cases.append(_case("pipe_03", "pipes", "管道接 wc 字符数",
        "printf 'hello' | wc -c\n"))
    cases.append(_case("pipe_04", "pipes", "管道内命令替换",
        "printf '%s\\n' $(printf 'x\\ny\\n' | sort)\n",
        "contract-diff", "管道内捕获换行拆分差异，同 quote_06"))

    # 7) 重定向
    cases.append(_case("redir_01", "redirect", "stdout 覆盖与追加",
        "echo hi > m_redir_a; printf 'a='; cat m_redir_a; echo ho >> m_redir_a; printf 'b='; cat m_redir_a\n"))
    cases.append(_case("redir_02", "redirect", "stdin 重定向",
        "printf 'line1\\nline2\\n' > m_redir_f; cat < m_redir_f\n"))
    cases.append(_case("redir_03", "redirect", "stderr 重定向到文件",
        "sh -c 'echo e1 >&2' 2> m_redir_err; cat m_redir_err\n"))
    cases.append(_case("redir_04", "redirect", "stderr 追加",
        "sh -c 'echo e1 >&2' 2> m_redir_e2; sh -c 'echo e2 >&2' 2>> m_redir_e2; cat m_redir_e2\n"))
    cases.append(_case("redir_05", "redirect", "2>&1 合并顺序",
        "sh -c 'echo O; echo E >&2' 2>&1 | sort\n"))
    cases.append(_case("redir_06", "redirect", "先 2>&1 再重定向 stdout",
        "sh -c 'echo O; echo E >&2' > m_redir_both 2>&1; cat m_redir_both\n"))

    # 8) && / || / ; 逻辑链
    cases.append(_case("logic_01", "logic", "&& 短路成功",
        "true && printf '%s\\n' yes\n"))
    cases.append(_case("logic_02", "logic", "|| 短路失败",
        "false || printf '%s\\n' no\n"))
    cases.append(_case("logic_03", "logic", "分号串联与退出码",
        "command false; printf 'code:%s\\n' $?; command true || printf '%s\\n' fallback\n"))
    cases.append(_case("logic_04", "logic", "&& 失败后 || 兜底",
        "false && echo no || echo yes; echo $?\n"))
    cases.append(_case("logic_05", "logic", "空语句分号",
        "echo one;; echo two\n"))

    # 9) 环境变量前缀
    cases.append(_case("env_01", "env-prefix", "环境前缀只影响子进程",
        "ZZ_PROBE=abc env | grep '^ZZ_PROBE='; printf 'outer:[%s]\\n' \"$ZZ_PROBE\"\n"))
    cases.append(_case("env_02", "env-prefix", "带空格的值加引号",
        "ZZ_PROBE='a b' sh -c 'printf \"<%s>\\n\" \"$ZZ_PROBE\"'; printf '<%s>\\n' \"$ZZ_PROBE\"\n"))

    # 10) 负数 / 数值参数
    cases.append(_case("neg_01", "negatives", "裸负数参数",
        "printf '%s\\n' -5 -3.2 -0\n"))
    cases.append(_case("neg_02", "negatives", "负数经 -- 传递",
        "printf '%s\\n' -- -x -1.5\n"))
    cases.append(_case("neg_03", "negatives", "test 数值比较",
        "test 3 -gt 2 && printf '%s\\n' gt\n"))

    # 11) true / false 状态
    cases.append(_case("tf_01", "true-false", "独立 true/false 退出码",
        "true; printf 't:%s\\n' $?; false; printf 'f:%s\\n' $?\n"))
    cases.append(_case("tf_02", "true-false", "内建 true/false 命令链",
        "command true && printf '%s\\n' t-ok; command false || printf '%s\\n' f-ok\n"))

    # 12) 命令未找到 127
    cases.append(_case("nf_01", "notfound", "不存在的外部命令退出 127",
        "definitely_no_such_cmd_mynux_probe_9x\n",
        notes="期望退出码 127；stderr 含 not found"))
    cases.append(_case("nf_02", "notfound", "不存在命令经管道后的退出码",
        "definitely_no_such_cmd_mynux_probe_9y | cat; echo $?\n",
        "contract-diff", "mynux 管道首阶段失败即整体失败取首个失败码；shell 取末位命令状态"))

    # 13) 路径
    cases.append(_case("path_01", "paths", "HOME 展开",
        "printf '%s\\n' \"$HOME\"\n", "env-diff", "HOME 可用性/取值随平台与参考 shell 环境不同"))
    cases.append(_case("path_02", "paths", "pwd 内建",
        "pwd\n", "env-diff", "路径分隔符 / 与 \\ 及绝对路径随平台不同，单独标注"))
    cases.append(_case("path_03", "paths", "相对路径脚本调用",
        "sh ./m_helper.sh\n", notes="同目录提供 m_helper.sh"))
    cases.append(_case("path_04", "paths", "绝对路径 echo 命令",
        "/bin/echo abs-echo\n", "skip", "Windows BusyBox 无 /bin/echo 绝对路径；仅 Linux 侧可参考"))

    # 14) 随机化补充（固定种子）
    sample_words = ["alpha", "beta", "gamma", "delta", "42", "-7", "1.5", "a b", "x-y"]
    for i in range(8):
        n = rng.randint(2, 5)
        words = [rng.choice(sample_words) for _ in range(n)]
        argv = " ".join("'" + w + "'" if " " in w or "-" in w else w for w in words)
        cases.append(_case(f"rnd_{i+1:02d}", "random-argv", f"随机 argv 组合 #{i+1}",
            f"printf '<%s>\\n' {argv}\n"))

    # 15) 命令替换
    cases.append(_case("sub_01", "substitution", "命令替换链式输出",
        "echo $(printf a; printf b); echo \"pre$(printf 'y z')post\"\n",
        "contract-diff", "捕获换行/词拆分差异"))
    cases.append(_case("sub_02", "substitution", "词中命令替换",
        "echo pre$(printf 'x')post; echo \"pre$(printf 'y')post\"\n"))

    # 16) 已知实现缺口（解析期拒绝，单独记录，不计失败）
    cases.append(_case("gap_brace", "known-gap", "${var} 大括号展开",
        "printf '<%s>\\n' ${NO_SUCH_VAR}\n",
        "known-gap", "命令层未解析 ${...} 大括号（规范 §5.2 与实现存在偏差），解析期报错"))
    cases.append(_case("gap_assign", "known-gap", "shell 裸赋值语句",
        "X=hello; printf '<%s>\\n' $X\n",
        "known-gap", "独立 shell 赋值语句不属于命令层；语言内绑定走 let/set"))
    cases.append(_case("gap_capture_redir", "known-gap", "捕获内重定向",
        "echo $(printf out; printf err >&2)\n",
        "known-gap", "$() 捕获内部暂不解析重定向"))

    # 17) 契约外 shell 控制流
    cases.append(_case("shellflow_01", "shell-control-flow", "shell if 条件（契约外，跳过）",
        "if [ 3 -gt 2 ]; then echo yes; fi\n", "skip",
        "shell if/[ ] 条件控制流不在 0.3 命令层契约内"))
    cases.append(_case("shellflow_02", "shell-control-flow", "shell for 列表（契约外，跳过）",
        "for x in a b c; do echo $x; done\n", "skip",
        "shell for-in 列表遍历不属于 Mynux 命令层语义"))

    return cases


def write_cases(cases):
    d = CASES / "shell"
    d.mkdir(parents=True, exist_ok=True)
    helpers = {"m_helper.sh": "echo helper-ran\n"}
    for name, content in helpers.items():
        (d / name).write_text(content, encoding="utf-8", newline="\n")
    manifest = []
    for c in cases:
        (d / f"{c['id']}.mynux").write_text(c["script"], encoding="utf-8", newline="\n")
        manifest.append({k: v for k, v in c.items() if k != "script"})
    (d / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return cases


if __name__ == "__main__":
    cs = build_shell_cases()
    write_cases(cs)
    print(f"shell cases: {len(cs)}")
