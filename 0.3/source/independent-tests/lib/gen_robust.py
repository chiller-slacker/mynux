# -*- coding: utf-8 -*-
"""
类④生成器：恶意格式 / 健壮性 / GC 压力用例（固定种子，原始字节落盘）。
分类 kind：
  malformed   — 语法/编码畸形，期望被解析层或读取层拒绝，不得崩溃/挂死
  recursion   — 递归深度与资源
  gc          — 长循环、活跃根、循环引用、大量容器分配
  cyclic      — 循环引用显示与相等（有效程序）
每个用例记录期望结论 expected: rejected | ok | runtime-err
"""
import json
from pathlib import Path
from common import CASES, SEED_ROBUST

ROBUST_DIR = CASES / "robust"


def _write(cid, kind, title, data: bytes, expected, notes="", tags=None):
    ROBUST_DIR.mkdir(parents=True, exist_ok=True)
    (ROBUST_DIR / f"{cid}.mynux").write_bytes(data)
    return {
        "id": cid, "kind": kind, "title": title, "expected": expected,
        "notes": notes, "tags": tags or [kind],
    }


def build():
    cases = []

    # ---- A. 畸形语法 ----
    cases.append(_write("mal_unclosed_dquote", "malformed", "未闭合双引号",
        'echo "abc'.encode(), "rejected"))
    cases.append(_write("mal_unclosed_squote", "malformed", "未闭合单引号",
        "echo 'abc".encode(), "rejected"))
    cases.append(_write("mal_unclosed_block", "malformed", "未闭合函数块",
        "function main {\n    echo 1\n".encode(), "rejected"))
    cases.append(_write("mal_unclosed_paren", "malformed", "未闭合括号",
        "echo (1 + 2".encode(), "rejected"))
    cases.append(_write("mal_half_escape", "malformed", "串尾反斜杠转义",
        'echo "abc\\"'.encode(), "rejected"))
    cases.append(_write("mal_str_escape", "malformed", "串内未知转义",
        'echo "a\\qb"'.encode(), "ok-or-rejected", "未知转义按字面保留（宽松处理），不崩溃"))

    for depth in (50, 100, 200):
        src = "echo " + "(" * depth + "1" + ")" * depth + "\n"
        cases.append(_write(f"mal_deep_paren_{depth}", "malformed", f"深嵌套括号 {depth}",
            src.encode(), "ok-or-rejected", "深嵌套不应栈溢出崩溃"))
    for depth in (50, 100):
        src = "function main {\n" + "    " * 1
        body = "echo " + "{" * depth + "1" + "}" * depth + "\n"
        src += body + "}\n"
        cases.append(_write(f"mal_deep_block_{depth}", "malformed", f"深嵌套块 {depth}",
            src.encode(), "rejected", "深嵌套不应栈溢出崩溃"))

    # 超长 token
    ident = "x" * 20000
    cases.append(_write("mal_long_ident", "malformed", "超长标识符 20KB",
        f"let {ident} 1\necho ${ident}\n".encode(), "ok-or-rejected"))
    long_str = "y" * 20000
    cases.append(_write("mal_long_string", "malformed", "超长字符串 20KB",
        f'echo "{long_str}"\n'.encode(), "ok-or-rejected"))

    # 非法 UTF-8 / NUL（原始字节）
    cases.append(_write("mal_invalid_utf8", "malformed", "非法 UTF-8 字节 0xFF 0xFE",
        b"echo \xff\xfe hello\n", "rejected", "读取层应拒绝非法 UTF-8"))
    cases.append(_write("mal_nul", "malformed", "源码内嵌 NUL 字节",
        b"echo a\x00b\n", "ok-or-rejected", "NUL 被剥离/宽容处理，不得崩溃"))

    # ---- B. 递归 / 资源 ----
    cases.append(_write("rob_rec_300", "recursion", "线性递归 300 层",
        'function deep n:Int returns:Int {\n    if n == 0 { return 0 }\n    return (deep (n - 1)) + 1\n}\nfunction main { echo (deep 300) }\n'.encode(),
        "ok", "限内递归应完成；Linux 低 ulimit 下可能暴露 FD 耗尽"))
    cases.append(_write("rob_rec_600", "recursion", "线性递归 600 层（超深度上限）",
        'function deep n:Int returns:Int {\n    if n == 0 { return 0 }\n    return (deep (n - 1)) + 1\n}\nfunction main {\n    try { echo (deep 600) } catch e { echo "depth-caught" }\n}\n'.encode(),
        "ok", "超 512 深度应被捕获，不得栈溢出"))
    cases.append(_write("rob_rec_unbounded", "recursion", "无界递归到深度上限",
        'function rec n:Int returns:Int { return (rec (n + 1)) }\nfunction main {\n    try { rec 0 } catch e { echo "unbounded-caught" }\n}\n'.encode(),
        "ok", "应在深度上限处受控报错"))
    cases.append(_write("rob_rec_mutual", "recursion", "互递归",
        'function even n:Int returns:Bool {\n    if n == 0 { return true }\n    return (odd (n - 1))\n}\nfunction odd n:Int returns:Bool {\n    if n == 0 { return false }\n    return (even (n - 1))\n}\nfunction main { echo (even 10) }\n'.encode(),
        "ok"))

    # ---- C. GC / 容器压力 ----
    cases.append(_write("gc_live_roots", "gc", "活跃根：保留 2 万元素 List",
        'function main {\n    let l collections.list 0\n    let i 0\n    while i < 20000 {\n        collections.push $l i\n        set i i + 1\n    }\n    echo "len:" (l.len)\n    echo "first:" (l.first) "last:" (l.last)\n}\n'.encode(),
        "ok", "活跃根不得被误清；末尾值必须可读"))
    cases.append(_write("gc_many_maps", "gc", "5000 个 Map 存入 List",
        'function main {\n    let out collections.list 0\n    let i 0\n    while i < 5000 {\n        let m collections.map "i" i\n        collections.push $out $m\n        set i i + 1\n    }\n    echo "maps:" (out.len)\n}\n'.encode(),
        "ok"))
    cases.append(_write("gc_drop_cycle", "gc", "循环引用对象随后丢弃",
        'function main {\n    let a collections.list 1\n    collections.push $a $a\n    let b collections.map "self" $a\n    set a null\n    set b null\n    let i 0\n    while i < 5000 {\n        let t collections.list i\n        set i i + 1\n    }\n    echo "dropped-cycle-done"\n}\n'.encode(),
        "ok", "丢弃环后分配压力下不得崩溃/误清活跃值"))
    cases.append(_write("gc_closure_roots", "gc", "闭包持有活跃根",
        'function build {\n    let acc collections.list 10 20 30\n    function get returns:List {\n        return acc\n    }\n    return get\n}\nfunction main {\n    let g build\n    let r g\n    echo "closure-root:" (r.len)\n}\n'.encode(),
        "ok", "闭包捕获的根不得被误清"))
    cases.append(_write("gc_intermediate", "gc", "大量不保留的中间分配",
        'function main {\n    let i 0\n    while i < 30000 {\n        let t collections.list i (i + 1)\n        set i i + 1\n    }\n    echo "intermediate-done"\n}\n'.encode(),
        "ok", "中间值应可回收，不 OOM/不挂死"))

    # ---- D. 循环引用显示 / 相等 ----
    cases.append(_write("rob_cyc_list", "cyclic", "自环 List 显示与自相等",
        'function main {\n    let a collections.list 1\n    collections.push $a $a\n    echo "list:" $a\n    echo "eq:" (a == a)\n}\n'.encode(), "ok"))
    cases.append(_write("rob_cyc_map", "cyclic", "自环 Map 显示",
        'function main {\n    let m collections.map "self" 1\n    collections.set $m "self" $m\n    echo "map:" $m\n}\n'.encode(), "ok"))
    cases.append(_write("rob_cyc_object", "cyclic", "自环 Object 显示与自相等",
        'class Box {\n    field ref Any\n    constructor r:Any { set self.ref r }\n}\nfunction main {\n    let b Box null\n    set b.ref b\n    echo "self:" (b == b)\n    echo $b\n}\n'.encode(), "ok"))
    cases.append(_write("rob_cyc_eq", "cyclic", "同构环相等/不同构不等",
        'function main {\n    let a collections.list 1\n    collections.push $a $a\n    let c collections.list 1\n    collections.push $c $c\n    let d collections.list 2\n    collections.push $d $d\n    echo "iso:" (a == c) "diff:" (a == d)\n}\n'.encode(), "ok"))

    return cases


def write_cases():
    cases = build()
    manifest = [{k: v for k, v in c.items()} for c in cases]
    (ROBUST_DIR / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return cases


if __name__ == "__main__":
    cs = write_cases()
    print(f"robust cases: {len(cs)}")
