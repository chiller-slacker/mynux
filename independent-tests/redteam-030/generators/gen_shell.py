# -*- coding: utf-8 -*-
"""
类①生成器：Linux 命令层 vs 参考 shell（Windows=BusyBox ash，Kali=dash）差分。

覆盖：声明关键字同名回退、引号/argv、选项、变量、glob、管道、重定向、&&/||、
环境前缀、负数、true/false、notfound 127、路径。
每条同时产出 .mynux 源与同名 .sh 参考脚本（文本一致），由执行器在各自干净临时目录运行。
"""
import random
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import SEED_SHELL, CASES  # noqa: E402


def _s(cid, category, source, mode="exit_stdout", note="", env_diff=False):
    return {
        "id": cid, "category": category, "source": source,
        "mode": mode, "note": note, "env_diff": env_diff,
        "tags": ["shell", category],
    }


def systematic():
    cases = []

    # --- 声明关键字同名 / 关键字作为参数 ---
    cases += [
        _s("sh_kw_01", "keyword-fallback", "type echo\n", "exit_only", "type 内建回退，文案不做硬比对"),
        _s("sh_kw_02", "keyword-fallback", "type printf\n", "exit_only"),
        _s("sh_kw_03", "keyword-fallback", "type -a echo\n", "exit_only"),
        _s("sh_kw_04", "keyword-argv",
           "printf '%s\\n' interface enum type extends implements Foo.Bar\n",
           "exit_stdout", "关键字作为外部命令参数零改写"),
        _s("sh_kw_05", "keyword-argv",
           "printf '%s\\n' type echo class Dog Color.Red\n", "exit_stdout"),
        _s("sh_kw_06", "keyword-fallback", "enum foo\n", "exit_stdout", "不完整枚举声明回退为未找到命令 127"),
        _s("sh_kw_07", "keyword-fallback", "type echo extra\n", "exit_only"),
    ]

    # --- 引号 / argv ---
    cases += [
        _s("sh_q_01", "quotes-argv", "printf '%s\\n' \"a b\" 'c d' plain\n", "exit_stdout"),
        _s("sh_q_02", "quotes-argv", "printf '<%s>\\n' a\"\"b '' x a${UNSET_VAR_X}b\n", "exit_stdout", "空串拼接 / 未定义变量展开为空"),
        _s("sh_q_03", "quotes-argv", "printf '%s\\n' \"quoted 'single' inside\"\n", "exit_stdout"),
        _s("sh_q_04", "quotes-argv", "printf '%s\\n' 'single $HOME not expanded'\n", "exit_stdout"),
        _s("sh_q_05", "quotes-argv", "printf '<%s>\\n' \"dollar:\\$HOME\" \"esc:\\\".txt\"\n", "exit_stdout"),
        _s("sh_q_06", "quotes-argv", "echo \"hash#inside\" a#b\n", "exit_stdout"),
    ]

    # --- 选项 / 负数 / -- ---
    cases += [
        _s("sh_opt_01", "options", "test 3 -gt 2 && echo yes || echo no\n", "exit_stdout"),
        _s("sh_opt_02", "options", "printf '%s\\n' -- -x\n", "exit_stdout"),
        _s("sh_opt_03", "options", "printf '%s\\n' -5 -5.5 -0\n", "exit_stdout"),
        _s("sh_opt_04", "options", "printf '%.1f\\n' 3.14\n", "exit_stdout"),
        _s("sh_opt_05", "options", "printf '%s\\n' -- -x -- -y\n", "exit_stdout"),
        _s("sh_opt_06", "options", "test 0 -eq 0 && echo zero-ok\n", "exit_stdout"),
    ]

    # --- 变量展开 ---
    cases += [
        _s("sh_var_01", "variables", "echo $HOME\n", "exit_stdout", "HOME 依平台环境而定，单列 ENV", True),
        _s("sh_var_02", "variables", "echo $UNSET_VAR_XYZ\n", "exit_stdout", "未定义变量展开为空"),
        _s("sh_var_03", "variables", "echo \"status=$?\"\n", "exit_stdout"),
        _s("sh_var_04", "variables", "X=hello; echo $X\n", "exit_stdout"),
        _s("sh_var_05", "variables", "X=foo; echo pre${X}post\n", "exit_stdout"),
        _s("sh_var_06", "variables", "Y='a b'; printf '<%s>\\n' $Y \"$Y\" pre$Y.post\n", "exit_stdout"),
    ]

    # --- glob（干净目录，无匹配保留原模式）---
    cases += [
        _s("sh_glob_01", "glob", "printf '<%s>\\n' *.txt\n", "exit_stdout", "无匹配保留原模式"),
        _s("sh_glob_02", "glob", "printf '<%s>\\n' '*.txt' z*.txt\n", "exit_stdout"),
        _s("sh_glob_03", "glob", "printf '<%s>\\n' '[ab]' '[!a]' '?'\n", "exit_stdout"),
        _s("sh_glob_04", "glob", "printf '<%s>\\n' nomatch_* 123?\n", "exit_stdout"),
    ]

    # --- 管道 ---
    cases += [
        _s("sh_pipe_01", "pipe", "printf 'b\\na\\nc\\n' | sort\n", "exit_stdout"),
        _s("sh_pipe_02", "pipe", "printf 'b\\na\\nc\\n' | sort | sed -n '2p'\n", "exit_stdout"),
        _s("sh_pipe_03", "pipe", "printf x | wc -c\n", "exit_stdout"),
        _s("sh_pipe_04", "pipe", "printf 'alpha\\nbeta\\n' | head -1\n", "exit_stdout"),
    ]

    # --- 重定向 ---
    cases += [
        _s("sh_redir_01", "redirect", "printf 'one\\n' > rt_redir_a.txt; cat rt_redir_a.txt\n", "exit_stdout"),
        _s("sh_redir_02", "redirect", "printf 'one\\n' > rt_redir_a.txt; printf 'two\\n' >> rt_redir_a.txt; cat rt_redir_a.txt\n", "exit_stdout"),
        _s("sh_redir_03", "redirect", "printf 'body\\n' > rt_redir_b.txt; cat < rt_redir_b.txt\n", "exit_stdout"),
        _s("sh_redir_04", "redirect", "sh -c 'echo O; echo E >&2' > rt_both.txt 2>&1; cat rt_both.txt\n", "exit_stdout"),
        _s("sh_redir_05", "redirect", "sh -c 'echo O; echo E >&2' 2>&1 > rt_split.txt; cat rt_split.txt\n", "exit_stdout", "2>&1 与 > 顺序语义"),
        _s("sh_redir_06", "redirect", "sh -c 'echo e1 >&2' 2> rt_err.txt; sh -c 'echo e2 >&2' 2>> rt_err.txt; cat rt_err.txt\n", "exit_stdout"),
    ]

    # --- 命令链 && / || / ; ---
    cases += [
        _s("sh_logic_01", "logic", "command false && echo no || echo yes\n", "exit_stdout"),
        _s("sh_logic_02", "logic", "command true || echo no\n", "exit_stdout"),
        _s("sh_logic_03", "logic", "true; echo $?\n", "exit_stdout"),
        _s("sh_logic_04", "logic", "false; echo $?\n", "exit_stdout"),
        _s("sh_logic_05", "logic", "false || echo fallback\n", "exit_stdout"),
        _s("sh_logic_06", "logic", "true && echo chained && echo again\n", "exit_stdout"),
        _s("sh_logic_07", "logic", "echo one;; echo two\n", "exit_stdout", "空语句分隔"),
    ]

    # --- 环境前缀 ---
    cases += [
        _s("sh_env_01", "env-prefix", "FOO=bar env | grep '^FOO='\n", "exit_stdout"),
        _s("sh_env_02", "env-prefix", "FOO='a b' sh -c 'printf \"<%s>\\n\" \"$FOO\"'\n", "exit_stdout"),
        _s("sh_env_03", "env-prefix", "export BAR=z; env | grep '^BAR='\n", "exit_stdout"),
        _s("sh_env_04", "env-prefix", "A=1 B=2 env | grep -E '^(A|B)='\n", "exit_stdout"),
    ]

    # --- true / false / 127 ---
    cases += [
        _s("sh_tf_01", "true-false", "true\n", "exit_stdout"),
        _s("sh_tf_02", "true-false", "false\n", "exit_stdout"),
        _s("sh_tf_03", "true-false", "true && echo t; false || echo f\n", "exit_stdout"),
        _s("sh_nf_01", "notfound-127", "cmd_notfound_xyz123\n", "exit_only", "未找到命令退出 127"),
        _s("sh_nf_02", "notfound-127", "cmd_notfound_xyz123 && echo no\n", "exit_only"),
        _s("sh_nf_03", "notfound-127", "cmd_notfound_xyz123 || echo caught\n", "exit_stdout"),
        _s("sh_nf_04", "notfound-127", "cmd_notfound_xyz123 extra args\n", "exit_only"),
    ]

    # --- 路径 ---
    cases += [
        _s("sh_path_01", "path", "/bin/echo direct\n", "exit_stdout", "Windows 无 /bin/echo，路径差异单列 ENV", True),
        _s("sh_path_02", "path", "pwd\n", "exit_only", "cwd 不同，路径文案归一化后比对"),
        _s("sh_path_03", "path", "echo ~\n", "exit_only", "HOME 展开"),
        _s("sh_path_04", "path", "basename /usr/local/bin/prog\n", "exit_stdout"),
        _s("sh_path_05", "path", "dirname /usr/local/bin/prog\n", "exit_stdout"),
    ]

    return cases


def seeded_random():
    """固定种子随机：printf/echo/test  argv 与短命令链，避免 bashism。"""
    rng = random.Random(SEED_SHELL)
    cases = []
    words = ["alpha", "beta", "gamma", "123", "-7", "3.14", "hello world", "x-y", "dot.tex"]
    for i in range(24):
        n = rng.randint(1, 4)
        toks = [rng.choice(words) for _ in range(n)]
        quoted = []
        for t in toks:
            style = rng.choice(["plain", "single", "double"])
            if style == "plain":
                quoted.append(t)
            elif style == "single":
                quoted.append(f"'{t}'")
            else:
                quoted.append(f'"{t}"')
        body = " ".join(quoted)
        cases.append(_s(f"sh_rnd_{i+1:03d}", "random-argv",
                        f"printf '%s\\n' {body}\n", "exit_stdout", "固定种子随机 argv"))

    for i in range(12):
        kind = rng.choice(["cmp", "chain", "subst", "env"])
        if kind == "cmp":
            a, b = rng.randint(0, 20), rng.randint(0, 20)
            op = rng.choice(["-gt", "-lt", "-eq", "-ne"])
            src = f"test {a} {op} {b} && echo yes || echo no\n"
        elif kind == "chain":
            src = rng.choice([
                "command true && echo a\n",
                "command false || echo b\n",
                "true && echo c || echo d\n",
            ])
        elif kind == "subst":
            src = "echo \"pre$(printf 'xy')post\"\n"
        else:
            src = f"RANDVAR={rng.randint(1, 999)} env | grep '^RANDVAR='\n"
        cases.append(_s(f"sh_rnd_chain_{i+1:03d}", "random-chain", src, "exit_stdout",
                        "固定种子随机命令链"))
    return cases


def build():
    return systematic() + seeded_random()


def write_cases():
    d = CASES / "shell"
    d.mkdir(parents=True, exist_ok=True)
    cases = build()
    for c in cases:
        (d / f"{c['id']}.mynux").write_text(c["source"], encoding="utf-8", newline="\n")
        (d / f"{c['id']}.sh").write_text(c["source"], encoding="utf-8", newline="\n")
    manifest = [{k: v for k, v in c.items() if k != "source"} for c in cases]
    (d / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return cases


if __name__ == "__main__":
    cs = write_cases()
    print(f"shell={len(cs)}")
