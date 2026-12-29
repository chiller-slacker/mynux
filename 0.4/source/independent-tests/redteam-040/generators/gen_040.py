# -*- coding: utf-8 -*-
"""
redteam-040 生成器：性能优化版（Cranelift native + 字节码 VM + tree run）对抗用例。

分组：
  jit   —— 纯计算子集：算术/控制流/递归/Text/Bool/整型边界，run/vm/native 三后端对照。
  guard —— 参数/返回类型守卫、局部变型、Text 相等、Bool 算术、i64 MIN/-1、除零模零。
  gc    —— 活跃根：循环 List/Map/Object、闭包、异常、循环内重复分配。
  shell —— 命令层零改写、引号/argv、FD 重定向、环境前缀，对照参考 shell。

约定：表达式内函数调用必须外层括号；容器用 collections.list/map（方括号字面量为解析错误）。
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import CASES, SEED_JIT, SEED_GUARD, SEED_GC, SEED_SHELL  # noqa: E402

MANIFEST_VERSION = 1


def case(cid, group, family, source, expect_exit=0, vm_compatible=True, note=""):
    return {"id": cid, "group": group, "family": family, "expect_exit": expect_exit,
            "vm_compatible": vm_compatible, "note": note, "source": source}


# ---------------------------------------------------------------------------
# jit：纯计算，三后端对照
# ---------------------------------------------------------------------------

def jit_cases():
    c = []
    c.append(case("jit_arith", "jit", "arith", '''function main {
    let x (7 + 5) * 3 - 4
    let neg -12
    echo "x:" $x "neg:" $neg "mod:" (17 % 5) "div:" (17 / 5)
    echo "cmp:" (3 < 4) (4 >= 4) (5 == 5) (6 != 7)
    echo "neg-div:" (-7 / 2) "neg-mod:" (-7 % 2)
}
'''))
    c.append(case("jit_wrap", "jit", "int-boundary", '''function main {
    let max 9223372036854775807
    let min (-9223372036854775807 - 1)
    echo "add:" (max + 1)
    echo "neg:" (-min)
    echo "div:" (min / -1) "mod:" (min % -1)
    echo "mul:" (min * 1) "sub:" (min - 1)
    echo "negmod:" (-17 % 5)
}
'''))
    c.append(case("jit_control", "jit", "control-flow", '''function main {
    let i 0
    let even 0
    let odd 0
    while i < 10 {
        set i i + 1
        if i % 2 == 0 {
            if i == 6 { continue }
            set even even + i
        } else {
            set odd odd + i
        }
    }
    echo "even:" $even "odd:" $odd
    let total 0
    for x in (collections.list 1 2 3 4 5) {
        if x == 3 { break }
        set total total + x
    }
    echo "for-total:" $total
}
'''))
    c.append(case("jit_recursion", "jit", "recursion", '''function fact n:Int returns:Int {
    if n <= 1 { return 1 }
    return n * (fact (n - 1))
}
function gcd a:Int b:Int returns:Int {
    if b == 0 { return a }
    return (gcd b (a % b))
}
function fib n:Int returns:Int {
    if n < 2 { return n }
    return (fib (n - 1)) + (fib (n - 2))
}
function main {
    echo "fact:" (fact 7) "gcd:" (gcd 48 18) "fib:" (fib 12)
}
'''))
    c.append(case("jit_mutual", "jit", "mutual-recursion", '''function isEven n:Int returns:Bool {
    if n == 0 { return true }
    return (isOdd (n - 1))
}
function isOdd n:Int returns:Bool {
    if n == 0 { return false }
    return (isEven (n - 1))
}
function main {
    echo "even10:" (isEven 10) "odd7:" (isOdd 7)
}
'''))
    c.append(case("jit_text", "jit", "text", '''function main {
    let a "hello"
    let b "hello"
    let c "world"
    echo "eq:" (a == b) "ne:" (a == c)
    echo "cat:" (a + "-" + c)
    echo "len:" (a.len) "upper:" (b.upper) "trim:" ("  x  ".trim)
    echo "contains:" (a.contains "ll") "cmp:" ("a" < "b")
    echo "split:" (a.split "l")
}
'''))
    c.append(case("jit_bool", "jit", "bool", '''function main {
    echo "and:" (true and false) "or:" (false or true) "not:" (not true)
    echo "andtrue:" (true and true) "notfalse:" (not false)
    let x 5
    echo "cmp-x:" (x > 2) (x <= 5) (x == 5) (x != 6)
    echo "chain:" ((x > 1) and (x < 10))
}
'''))
    c.append(case("jit_inert", "jit", "inert-chunk", '''const GLOBAL 42
let TOP_LEVEL 100

function helper n:Int returns:Int {
    return n * 2
}

function main {
    echo "global:" $GLOBAL "top:" $TOP_LEVEL "helper:" (helper 7)
}
'''))
    c.append(case("native_bool_cmp", "jit", "native-bool-erasure", '''function main {
    echo "lit:" (3 < 4) (5 == 5)
    let x 5
    echo "var:" (x > 2) (x == 5)
}
''', 0, True, "最小复现：native 把比较 Bool 渲染为 1/0（run/vm 为 true/false）"))
    c.append(case("jit_nested_local", "jit", "local-variant", '''function scale n:Int returns:Int {
    let m n * 2
    function inner k:Int returns:Int {
        return m + k
    }
    return (inner 3)
}
function main {
    let x 10
    if true {
        let x 20
        echo "inner:" $x
    }
    echo "outer:" $x "scale:" (scale 4)
}
''', 0, False, "嵌套函数闭包（VM 子集外，单列 SKIP）"))
    return c


# ---------------------------------------------------------------------------
# guard：类型守卫与边界负例
# ---------------------------------------------------------------------------

def guard_cases():
    c = []
    c.append(case("g_type_param_int", "guard", "type-guard", '''function identity x:Int returns:Int {
    return x
}
function main {
    echo (identity "bad")
}
''', 2, True, "Int 形参收到 Text → TypeError exit2"))
    c.append(case("g_type_param_text", "guard", "type-guard", '''function greet w:Text returns:Text {
    return w
}
function main {
    echo (greet 5)
}
''', 2, True, "Text 形参收到 Int → TypeError exit2"))
    c.append(case("g_return_mismatch", "guard", "type-guard", '''function bad returns:Int {
    return "x"
}
function main {
    echo (bad)
}
''', 2, True, "返回类型 Int 给 Text → TypeError exit2"))
    c.append(case("native_main_bool_return", "guard", "entry-return-type", '''function main returns:Bool {
    return 3 < 4
}
''', 2, True, "main 返回 Bool → CLI TypeError: main 必须返回 Int 或 Null，实际返回 Bool，exit2；native 编译前 Unsupported 回退完整 run"))
    c.append(case("g_local_shadow", "guard", "binding", '''function main {
    let x 10
    if true {
        let x 20
        echo "inner:" $x
    }
    echo "outer:" $x
}
''', 0, True, "块内遮蔽外层，两端一致"))
    c.append(case("g_text_eq_cross", "guard", "type-guard", '''function main {
    echo (1 == "1")
}
''', 2, True, "Int 与 Text 相等比较 → TypeError exit2"))
    c.append(case("g_bool_and_nonbool", "guard", "type-guard", '''function main {
    echo (true and 1)
}
''', 2, True, "and 右操作数非 Bool → TypeError exit2"))
    c.append(case("g_bool_add", "guard", "type-guard", '''function main {
    echo (true + 1)
}
''', 2, True, "Bool 加法 → TypeError exit2"))
    c.append(case("g_condition_nonbool", "guard", "type-guard", '''function main {
    if 5 { echo "wrong" }
}
''', 2, True, "if 条件非 Bool → TypeError exit2"))
    c.append(case("g_min_div", "guard", "int-boundary", '''function main {
    let min (-9223372036854775807 - 1)
    echo "div:" (min / -1) "mod:" (min % -1) "neg:" (-min)
}
''', 0, True, "MIN / -1、MIN % -1、MIN 取负，回绕约定 exit0"))
    c.append(case("g_div_zero_caught", "guard", "div-zero", '''function main {
    try {
        let x 10 / 0
        echo $x
    } catch e {
        echo "int-div-zero"
    }
}
''', 0, True, "Int 除零被捕获 exit0"))
    c.append(case("g_mod_zero_caught", "guard", "div-zero", '''function main {
    try {
        let x 10 % 0
        echo $x
    } catch e {
        echo "int-mod-zero"
    }
}
''', 0, True, "Int 模零被捕获 exit0"))
    c.append(case("g_div_zero_uncaught", "guard", "div-zero", '''function main {
    let x 10 / 0
    echo $x
}
''', 1, True, "未捕获 Int 除零 exit1"))
    c.append(case("g_mod_zero_uncaught", "guard", "div-zero", '''function main {
    let x 10 % 0
    echo $x
}
''', 1, True, "未捕获 Int 模零 exit1"))
    c.append(case("g_neg_mod", "guard", "int-boundary", '''function main {
    echo "negdiv:" (-7 / 2) "negmod:" (-7 % 2) "posmod:" (7 % 2)
}
''', 0, True, "负数整除向零截断，取余符号跟随被除数"))
    c.append(case("g_param_int_mismatch_call", "guard", "type-guard", '''function add a:Int b:Int returns:Int {
    return a + b
}
function main {
    echo (add "x" 2)
}
''', 2, True, "多参 Int 形参收到 Text → TypeError exit2"))
    return c


# ---------------------------------------------------------------------------
# gc：活跃根 / 循环引用 / 闭包 / 异常 / 循环分配
# ---------------------------------------------------------------------------

def gc_cases():
    c = []
    c.append(case("gc_list_self", "gc", "cyclic-list", '''function main {
    let a collections.list 1
    collections.push $a $a
    echo "list-eq:" (a == a) "len:" (a.len)
    echo "list:" $a
}
''', 0, True, "自环 List 活跃根，显示/自相等不崩"))
    c.append(case("gc_map_self", "gc", "cyclic-map", '''function main {
    let m collections.map "self" 1
    collections.set $m "self" $m
    echo "map-eq:" (m == m) "len:" (m.len)
    echo "map:" $m
}
''', 0, True, "自环 Map 活跃根"))
    c.append(case("gc_obj_self", "gc", "cyclic-object", '''class Box {
    field ref Any
    constructor r:Any {
        set self.ref r
    }
}
function main {
    let b Box null
    set b.ref b
    echo "box-eq:" (b == b)
}
''', 0, True, "自环 Object 活跃根"))
    c.append(case("gc_cross", "gc", "cyclic-cross", '''function main {
    let a collections.list 1
    let m collections.map "ref" $a
    collections.push $a $m
    echo "list-eq:" (a == a) "map-eq:" (m == m)
}
''', 0, True, "List/Map 交叉环"))
    c.append(case("gc_closure", "gc", "closure", '''function makeAdder base:Int {
    function inner n:Int returns:Int {
        return base + n
    }
    return inner
}
function main {
    let add makeAdder 10
    echo "closure:" (add 7)
    let add2 makeAdder 20
    echo "closure2:" (add2 5)
}
''', 0, False, "闭包捕获外层（VM 子集外，单列 SKIP）"))
    c.append(case("gc_closure_nested", "gc", "closure", '''function outer base:Int {
    function middle k:Int {
        function inner n:Int returns:Int {
            return base + k + n
        }
        return inner
    }
    return middle
}
function main {
    let mid outer 100
    let f mid 10
    echo "nested:" (f 1)
}
''', 0, False, "嵌套闭包链（VM 子集外，单列 SKIP）"))
    c.append(case("gc_exception", "gc", "exception", '''import std.collections
function risky n:Int returns:Int {
    if n < 0 {
        throw "negative"
    }
    return n * 2
}
function main {
    let buf collections.list
    try {
        let v risky 5
        collections.push $buf $v
        echo "ok:" (risky 5)
    } catch e {
        echo "caught:" $e.message
        collections.push $buf "recovered"
    }
    try {
        let w risky -3
        echo $w
    } catch e {
        echo "caught2:" $e.message
    }
    echo "buf:" $buf
}
''', 0, False, "import std.collections，VM 子集外单列 SKIP"))
    c.append(case("gc_loop_alloc", "gc", "loop-alloc", '''import std.collections
function main {
    let l collections.list
    let m collections.map
    let i 0
    while i < 50 {
        set i i + 1
        collections.push $l i
        collections.set $m "k$i" $i
    }
    echo "len:" (l.len) "maplen:" (m.len)
    echo "sum:" (collections.get $l 49) (m.get "k50")
}
''', 0, False, "import std.collections，VM 子集外单列 SKIP"))
    c.append(case("gc_obj_closure", "gc", "cyclic-closure", '''class Holder {
    field fn Any
    constructor f:Any {
        set self.fn f
    }
}
function build base:Int {
    function add n:Int returns:Int {
        return base + n
    }
    let h Holder null
    set h.fn add
    return h
}
function main {
    let h build 30
    let g h.fn
    echo "holder:" (g 5)
}
''', 0, False, "Object 持有闭包（VM 子集外，单列 SKIP）"))
    c.append(case("gc_rec_depth", "gc", "deep-recursion", '''function deep n:Int returns:Int {
    if n == 0 { return 0 }
    return (deep (n - 1)) + 1
}
function main {
    echo "d300:" (deep 300)
    try {
        echo "d700:" (deep 700)
    } catch e {
        echo "caught"
    }
}
''', 0, True, "深递归：限内 exit0，超限被捕获 exit0"))
    c.append(case("gc_mutual_recur", "gc", "mutual-recur", '''import std.collections
function even n:Int {
    if n == 0 { return true }
    return (odd (n - 1))
}
function odd n:Int {
    if n == 0 { return false }
    return (even (n - 1))
}
function main {
    let l collections.list
    let i 0
    while i < 20 {
        collections.push $l (even i)
        set i i + 1
    }
    echo "len:" (l.len) "last:" (collections.get $l 19)
}
''', 0, False, "import std.collections，VM 子集外单列 SKIP"))
    return c


# ---------------------------------------------------------------------------
# shell：命令层零改写 / FD 重定向 / 环境前缀（参考 shell）
# ---------------------------------------------------------------------------

def shell_cases():
    rows = []
    def sh(cid, category, mynux, ref, note="", env_diff=False):
        rows.append({"id": cid, "group": "shell", "category": category,
                     "mynux": mynux, "ref": ref, "note": note, "env_diff": env_diff})
    sh("sh_q_01", "quotes-argv",
       'printf \'%s\\n\' "a b" \'c d\' plain\n',
       "printf '%s\\n' \"a b\" 'c d' plain\n", "引号 argv 零改写")
    sh("sh_q_02", "quotes-argv",
       'printf \'<%s>\\n\' a""b \'\' x a${UNSET_VAR_X}b\n',
       "printf '<%s>\\n' a\"\"b '' x a${UNSET_VAR_X}b\n", "空串拼接 / 未定义变量为空")
    sh("sh_var_01", "variables", "X=hello; echo $X\n", "X=hello; echo $X\n")
    sh("sh_var_02", "variables", 'Y=\'a b\'; printf \'<%s>\\n\' $Y "$Y" pre$Y.post\n',
       "Y='a b'; printf '<%s>\\n' $Y \"$Y\" pre$Y.post\n")
    sh("sh_redir_01", "redirect",
       "printf 'one\\n' > rt40_a.txt; cat rt40_a.txt\n",
       "printf 'one\\n' > rt40_a.txt; cat rt40_a.txt\n", "FD 写文件再读回")
    sh("sh_redir_02", "redirect",
       "printf 'one\\n' > rt40_b.txt; printf 'two\\n' >> rt40_b.txt; cat rt40_b.txt\n",
       "printf 'one\\n' > rt40_b.txt; printf 'two\\n' >> rt40_b.txt; cat rt40_b.txt\n", "追加重定向")
    sh("sh_redir_03", "redirect",
       "printf 'body\\n' > rt40_c.txt; cat < rt40_c.txt\n",
       "printf 'body\\n' > rt40_c.txt; cat < rt40_c.txt\n", "输入重定向")
    sh("sh_redir_04", "redirect",
       "sh -c 'echo O; echo E >&2' > rt40_d.txt 2>&1; cat rt40_d.txt\n",
       "sh -c 'echo O; echo E >&2' > rt40_d.txt 2>&1; cat rt40_d.txt\n", "stderr 合并到 stdout")
    sh("sh_env_01", "env-prefix", "FOO=bar env | grep '^FOO='\n",
       "FOO=bar env | grep '^FOO='\n")
    sh("sh_env_02", "env-prefix", "export BAR=z; env | grep '^BAR='\n",
       "export BAR=z; env | grep '^BAR='\n")
    sh("sh_logic_01", "logic", "true; echo $?\n", "true; echo $?\n")
    sh("sh_logic_02", "logic", "false || echo fallback\n", "false || echo fallback\n")
    sh("sh_opt_01", "options", "test 3 -gt 2 && echo yes || echo no\n",
       "test 3 -gt 2 && echo yes || echo no\n")
    sh("sh_status_01", "status", "echo one; echo two\n", "echo one; echo two\n")
    return rows


def write_cases():
    lang = jit_cases() + guard_cases() + gc_cases()
    sdir = CASES / "shell"
    sdir.mkdir(parents=True, exist_ok=True)
    ldir = CASES / "lang"
    ldir.mkdir(parents=True, exist_ok=True)

    for x in lang:
        (ldir / f"{x['id']}.mynux").write_text(x["source"], encoding="utf-8", newline="\n")
    lang_mani = [{k: v for k, v in x.items() if k != "source"} for x in lang]
    (ldir / "manifest.json").write_text(
        json.dumps(lang_mani, ensure_ascii=False, indent=2), encoding="utf-8")

    shells = shell_cases()
    for s in shells:
        (sdir / f"{s['id']}.mynux").write_text(s["mynux"], encoding="utf-8", newline="\n")
        (sdir / f"{s['id']}.sh").write_text(s["ref"], encoding="utf-8", newline="\n")
    (sdir / "manifest.json").write_text(
        json.dumps([{k: v for k, v in s.items() if k != "mynux"} for s in shells],
                   ensure_ascii=False, indent=2), encoding="utf-8")

    return lang, shells


if __name__ == "__main__":
    lang, shells = write_cases()
    print(f"lang={len(lang)} shell={len(shells)}")
