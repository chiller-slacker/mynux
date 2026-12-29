# -*- coding: utf-8 -*-
"""
类④生成器：恶意格式 / 健壮性用例（全新固定种子）。

检查目标：不得崩溃、不得死循环、不得误清活跃根；可控错误退出码落在 {0,1,2,127}。
覆盖：未闭合字符串/块/括号、深嵌套、超长 token、非法 UTF-8/NUL、整数边界、
循环 List/Map/Object repr 与 eq、json 循环、GC 长循环与活跃根、递归深度。
"""
import random
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import SEED_ROBUST, CASES  # noqa: E402


def _r(cid, category, source, note="", binary=False, expect=(0, 1, 2, 127), vm_compatible=True):
    return {
        "id": cid, "category": category, "source": source, "note": note,
        "binary": binary, "expect_exit": list(expect), "vm_compatible": vm_compatible,
        "tags": ["robust", category],
    }


def build():
    cases = []

    # --- 未闭合字符串 ---
    cases += [
        _r("rb_str_01", "unclosed-string", 'function main {\n    echo "unterminated\n}\n', "双引号未闭合"),
        _r("rb_str_02", "unclosed-string", "function main {\n    echo 'unterminated\n}\n", "单引号未闭合"),
        _r("rb_str_03", "unclosed-string", 'let s "only opening\n', "顶层未闭合双引号"),
        _r("rb_str_04", "unclosed-string", 'echo "escape \\" still open\n', "引号内转义后仍未闭合"),
    ]

    # --- 未闭合块 / 括号 ---
    cases += [
        _r("rb_blk_01", "unclosed-block", 'function main {\n    if true {\n        echo a\n', "if 块未闭合"),
        _r("rb_blk_02", "unclosed-block", 'function main {\n    let l collections.list 1 2\n', "函数体未闭合"),
        _r("rb_blk_03", "unclosed-block", 'for x in 1 2 3 {\n    echo $x\n', "for 块未闭合"),
        _r("rb_par_01", "unclosed-paren", 'function main {\n    echo (1 + 2\n}\n', "圆括号未闭合"),
        _r("rb_par_02", "unclosed-paren", 'function main {\n    echo "a" "b"\n}\n', "缺右括号表达式"),
        _r("rb_brk_01", "unclosed-bracket", 'function main {\n    let l collections.list 1 2\n    echo l[0]\n}\n', "方括号下标形式"),
    ]

    # --- 深嵌套 ---
    cases += [
        _r("rb_nest_01", "deep-nesting",
           "function main {\n" + "    " * 1 + "if true {\n" +
           "".join("    " * d + "if true {\n" for d in range(2, 26)) +
           "        echo deep\n" +
           "}".join("" for _ in range(0)) +
           ("    }\n" * 25) + "}\n",
           "25 层嵌套 if 块"),
        _r("rb_nest_02", "deep-nesting",
           "function main {\n    echo (" + ("(" * 30) + "1 + 1" + (")" * 30) + ")\n}\n",
           "30 层嵌套括号表达式"),
        _r("rb_nest_03", "deep-nesting",
           "function main {\n    let x 1\n" +
           "".join("    set x x + 1\n" for _ in range(200)) +
           "    echo $x\n}\n",
           "200 条顺序语句（非递归）"),
    ]

    # --- 超长 token ---
    long_id = "a" * 5000
    long_str = "x" * 4000
    cases += [
        _r("rb_tok_01", "long-token", f"function main {{\n    let {long_id} 1\n    echo ${long_id}\n}}\n", "5000 字符标识符"),
        _r("rb_tok_02", "long-token", f'function main {{\n    let s "{long_str}"\n    echo (s.len)\n}}\n', "4000 字符字符串"),
        _r("rb_tok_03", "long-token", "echo " + "y" * 6000 + "\n", "6000 字符裸词"),
    ]

    # --- 非法 UTF-8 / NUL（二进制写入）---
    cases += [
        _r("rb_bin_01", "illegal-utf8", b"function main {\n    echo \xff\xfe broken\n}\n", "非法 UTF-8 字节序列", binary=True),
        _r("rb_bin_02", "illegal-utf8", b"echo \x00 null byte\n", "源码含 NUL 字节", binary=True),
        _r("rb_bin_03", "illegal-utf8", b"function main {\n    let s \"\xc3\x28\"\n    echo $s\n}\n", "不完整多字节序列", binary=True),
        _r("rb_bin_04", "illegal-utf8", b"# \xff\xfe comment\necho ok\n", "注释中的非法字节", binary=True),
    ]

    # --- 整数 / 字面量边界 ---
    cases += [
        _r("rb_int_01", "int-literal", "function main {\n    echo 999999999999999999999999999999\n}\n", "超大整数字面量"),
        _r("rb_int_02", "int-literal", "function main {\n    echo 000123\n}\n", "前导零整数字面量"),
        _r("rb_int_03", "int-literal", "function main {\n    echo 1.2.3.4\n}\n", "畸形浮点字面量"),
        _r("rb_int_04", "int-literal", "function main {\n    echo -9223372036854775809\n}\n", "超出 i64 负数字面量"),
        _r("rb_int_05", "int-literal", "function main {\n    echo 1e3 0x1F\n}\n", "指数/十六进制形式"),
    ]

    # --- 循环引用 repr / eq（不得无限递归）---
    cases += [
        _r("rb_cyc_01", "cyclic-repr-eq",
           "function main {\n    let a collections.list 1\n    collections.push $a $a\n    echo $a\n    echo (a == a)\n}\n", "自环 List repr/eq"),
        _r("rb_cyc_02", "cyclic-repr-eq",
           "function main {\n    let m collections.map \"self\" 1\n    collections.set $m \"self\" $m\n    echo $m\n}\n", "自环 Map repr"),
        _r("rb_cyc_03", "cyclic-repr-eq",
           "class Box {\n    field ref Any\n    constructor r:Any {\n        set self.ref r\n    }\n}\nfunction main {\n    let b Box null\n    set b.ref b\n    echo $b\n    echo (b == b)\n}\n", "自环 Object repr/eq"),
        _r("rb_cyc_04", "cyclic-repr-eq",
           "function main {\n    let a collections.list 1\n    let b collections.list 2\n    collections.push $a $b\n    collections.push $b $a\n    echo $a\n    echo $b\n    echo (a == a)\n}\n", "双节点环 repr"),
        _r("rb_cyc_05", "cyclic-repr-eq",
           "function main {\n    let a collections.list 1\n    collections.push $a $a\n    let b collections.list 1\n    collections.push $b $b\n    echo (a == b)\n}\n", "同构环 eq 共归纳"),
    ]

    # --- json 循环（必须抛可捕获错误，不得无限递归）---
    cases += [
        _r("rb_json_01", "json-cycle",
           "import std.json\nfunction main {\n    let a collections.list 1\n    collections.push $a $a\n    try {\n        json.stringify $a\n    } catch e {\n        echo \"cycle-caught\"\n    }\n}\n", "环 List json 序列化", vm_compatible=False),
        _r("rb_json_02", "json-cycle",
           "import std.json\nfunction main {\n    let m collections.map \"self\" 1\n    collections.set $m \"self\" $m\n    try {\n        json.stringify $m\n    } catch e {\n        echo \"map-cycle-caught\"\n    }\n}\n", "环 Map json 序列化", vm_compatible=False),
    ]

    # --- GC 长循环与活跃根 ---
    gc_loop = (
        "import std.collections\n"
        "function main {\n"
        "    let roots collections.list\n"
        "    let i 0\n"
        "    while i < 200 {\n"
        "        let a collections.list 0\n"
        "        let m collections.map \"v\" 1\n"
        "        collections.push $a $m\n"
        "        collections.set $m \"v\" $a\n"
        "        collections.push $roots $a\n"
        "        set i i + 1\n"
        "    }\n"
        "    echo \"roots:\" (roots.len)\n"
        "    echo \"head:\" (roots.get 0)\n"
        "}\n"
    )
    cases += [
        _r("rb_gc_01", "gc-long-loop", gc_loop, "200 个环容器挂在活跃根 roots 上，保留列表输出完整"),
    ]

    # --- 递归深度（必须有界报错，不得耗尽栈）---
    cases += [
        _r("rb_rec_01", "recursion-depth",
           "function deep n:Int returns:Int {\n    if n == 0 {\n        return 0\n    }\n    return (deep (n - 1)) + 1\n}\nfunction main {\n    try {\n        echo (deep 1000)\n    } catch e {\n        echo \"depth-caught\"\n    }\n}\n", "1000 层递归被边界捕获"),
        _r("rb_rec_02", "recursion-depth",
           "function rec n:Int returns:Int {\n    return (rec (n + 1))\n}\nfunction main {\n    try {\n        rec 0\n    } catch e {\n        echo \"unbounded\"\n    }\n}\n", "无界递归到深度上限"),
    ]

    # --- 注释 / 续行 / 词法滥用 ---
    cases += [
        _r("rb_lex_01", "comment-cont", "echo foo#bar; echo a\\#b; echo yes # comment\n", "词内 # 与续行"),
        _r("rb_lex_02", "comment-cont", "printf '<%s>\\n' foo\\\nbar hello \\\nworld\n", "行尾续行粘连"),
        _r("rb_lex_03", "comment-cont", "echo \"unterminated backslash\\\n", "续行后未闭合字符串"),
        _r("rb_lex_04", "comment-cont", "echo a#b c#d\n", "多个词内 #"),
    ]

    return cases


def write_cases():
    d = CASES / "robust"
    d.mkdir(parents=True, exist_ok=True)
    cases = build()
    for c in cases:
        p = d / f"{c['id']}.mynux"
        if c["binary"]:
            p.write_bytes(c["source"])
        else:
            p.write_text(c["source"], encoding="utf-8", newline="\n")
    manifest = [{k: v for k, v in c.items() if k != "source"} for c in cases]
    (d / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return cases


if __name__ == "__main__":
    cs = write_cases()
    print(f"robust={len(cs)}")
