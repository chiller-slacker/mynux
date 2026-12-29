# -*- coding: utf-8 -*-
"""
类②生成器：tree(run) vs bytecode VM 差分。
- 有效纯语言程序（固定种子）：覆盖 0.3 声明/继承/接口/enum/循环/try-catch/容器/Unicode。
- 系统边界用例：类型错误、除零、枚举错误、不可迭代、容器越界、递归深度、整数边界、
  循环引用显示与相等、json 循环、未定义/不可变绑定等。
vm_compatible=False 的用例（json/fs/process/外部命令）在 VM 侧单列跳过，不计失败。
"""
import random
import json
from pathlib import Path
from common import SEED_LANG_VALID, SEED_LANG_BOUNDARY, CASES


# ---------------------------------------------------------------------------
# 有效程序片段构造器
# ---------------------------------------------------------------------------

def _arith_program(rng, idx):
    a = rng.randint(-50, 50)
    b = rng.randint(-50, 50)
    op = rng.choice(["+", "-", "*"])
    expr = f"{a} {op} {b}"
    cmp_op = rng.choice(["<", ">", "<=", ">=", "==", "!="])
    cmp_expr = f"{a} {cmp_op} {b}"
    return f'''function main {{
    let x {expr}
    let flag {cmp_expr}
    let y {a} % {b if b != 0 else 7}
    echo "v:" $x "mod:" $y "cmp:" $flag
    echo "bool:" (true and false or true) "not:" (not false)
}}
'''


def _recursion_program(rng, idx):
    n = rng.randint(5, 14)
    variant = rng.choice(["fib", "fact", "sum"])
    if variant == "fib":
        body = f'''function fib n:Int returns:Int {{
    if n < 2 {{
        return n
    }}
    return (fib (n - 1)) + (fib (n - 2))
}}

function main {{
    echo "fib{n}:" (fib {n})
}}
'''
    elif variant == "fact":
        body = f'''function fact n:Int returns:Int {{
    if n <= 1 {{
        return 1
    }}
    return n * (fact (n - 1))
}}

function main {{
    echo "fact{n}:" (fact {n})
}}
'''
    else:
        body = f'''function sumTo n:Int returns:Int {{
    if n == 0 {{
        return 0
    }}
    return n + (sumTo (n - 1))
}}

function main {{
    echo "sum{n}:" (sumTo {n})
}}
'''
    return body


def _closure_program(rng, idx):
    base = rng.randint(1, 20)
    n = rng.randint(1, 20)
    return f'''function makeAdder base:Int {{
    function inner n:Int returns:Int {{
        return base + n
    }}
    return inner
}}

function main {{
    let add makeAdder {base}
    echo "add:" (add {n})
    let add2 makeAdder ({base} * 2)
    echo "add2:" (add2 {n})
}}
'''


def _list_program(rng, idx):
    vals = [rng.randint(0, 30) for _ in range(rng.randint(3, 6))]
    list_lit = " ".join(str(v) for v in vals)
    target = rng.randint(0, 30)
    return f'''function main {{
    let nums collections.list {list_lit}
    let total 0
    for x in nums {{
        set total total + x
    }}
    echo "len:" (nums.len) "sum:" $total
    echo "first:" (nums.first) "last:" (nums.last)
    echo "contains:" (nums.contains {target}) "get:" (nums.get 1)
    let dup collections.list "b" "a" "b" "c"
    echo "unique:" (collections.unique $dup)
    collections.push $nums {target}
    echo "after-push:" $nums
    echo "pop:" (collections.pop $nums)
}}
'''


def _map_program(rng, idx):
    pairs = [("k" + str(i), rng.randint(1, 50)) for i in range(rng.randint(2, 4))]
    map_lit = " ".join(f'"{k}" {v}' for k, v in pairs)
    probe = pairs[0][0]
    return f'''function main {{
    let m collections.map {map_lit}
    m.set "extra" 99
    echo "has:" (m.has "{probe}") "get:" (m.get "{probe}")
    echo "len:" (m.len) "keys:" (m.keys) "values:" (m.values)
    echo "default:" (m.get "missing" 77)
    let total 0
    for key in m {{
        set total total + (m.get $key)
    }}
    echo "map-sum:" $total
}}
'''


def _text_program(rng, idx):
    words = ["apple", "中文字", "Hello World", "abc-123", "😀🙂🙃", "  pad  ", "a,b,,c"]
    w = rng.choice(words)
    sep = rng.choice([",", "-", ""])
    return f'''function main {{
    let s "{w}"
    echo "len:" (s.len) "trim:" (s.trim) "lower:" (s.lower) "upper:" (s.upper)
    echo "contains:" (s.contains "a") "split:" (s.split "{sep}")
    echo "replace:" (s.replace "a" "X") "lines:" (text.lines "l1\\nl2")
    let chars s.split ""
    echo "chars:" $chars
    for ch in s {{
        echo "ch:" $ch
    }}
}}
'''


def _loop_program(rng, idx):
    n = rng.randint(3, 7)
    return f'''function main {{
    let i 0
    let acc 0
    while i < {n} {{
        set i i + 1
        if i == 3 {{
            continue
        }}
        if i == {n} {{
            break
        }}
        set acc acc + i
    }}
    echo "acc:" $acc
    let items collections.list 1 2 3 4 5
    let odd 0
    for x in items {{
        if x % 2 == 0 {{
            continue
        }}
        set odd odd + x
    }}
    echo "odd:" $odd
}}
'''


def _class_program(rng, idx):
    name = rng.choice(["Ann", "Bob", "Cai", "Duo"])
    age = rng.randint(18, 60)
    return f'''interface Speaker {{
    method speak words:Text returns:Text
}}

interface Named {{
    method name returns:Text
}}

interface Greeter extends Named {{
    method greet words:Text returns:Text
}}

class Animal {{
    field name Text
    constructor name:Text {{
        set self.name name
    }}
    method name returns:Text {{
        return self.name
    }}
}}

class Dog extends Animal implements Greeter, Speaker {{
    method speak words:Text returns:Text {{
        return words + "!"
    }}
    method greet words:Text returns:Text {{
        return self.name + ":" + words
    }}
}}

function main {{
    let d Dog "{name}"
    echo "name:" (d.name)
    echo "speak:" (d.speak "woof")
    echo "greet:" (d.greet "hi")
}}
'''


def _enum_program(rng, idx):
    variants = ["Red", "Green", "Blue"]
    v = rng.choice(variants)
    return f'''enum Color {{ Red Green Blue }}

function tag c:Color returns:Text {{
    match c {{
        case Color.Red {{ return "r" }}
        case Color.Green {{ return "g" }}
        default {{ return "b" }}
    }}
}}

function main {{
    let c Color.{v}
    echo "enum:" $c "same:" (c == Color.{v}) "diff:" (c == Color.Red)
    echo "tag:" (tag $c)
}}
'''


def _trycatch_program(rng, idx):
    return f'''function risky n:Int returns:Int {{
    if n < 0 {{
        throw "negative"
    }}
    return n * 2
}}

function main {{
    try {{
        echo "risky:" (risky 5)
    }} catch e {{
        echo "caught:" $e.message
    }}
    try {{
        let bad 1 + "2"
        echo $bad
    }} catch e {{
        echo "type-caught:" $e.code
    }}
    try {{
        let z 10 / 0
        echo $z
    }} catch e {{
        echo "div-caught"
    }}
}}
'''


def _json_runonly_program(rng, idx):
    return f'''function main {{
    let j json.parse "{{\\"name\\":\\"Mynux\\",\\"tags\\":[\\"linux\\",\\"command\\"],\\"n\\":2.5}}"
    echo "name:" $j.name "tag:" (collections.get $j.tags 0)
    echo "json:" (json.stringify $j)
    let m collections.map "a" 1 "b" 2
    echo "map-json:" (json.stringify $m)
}}
'''


def build_valid():
    rng = random.Random(SEED_LANG_VALID)
    cases = []
    builders = [
        ("arith", _arith_program, 30, True),
        ("recursion", _recursion_program, 20, True),
        ("closure", _closure_program, 16, False),
        ("list", _list_program, 26, True),
        ("map", _map_program, 22, True),
        ("text", _text_program, 24, True),
        ("loop", _loop_program, 22, True),
        ("class", _class_program, 18, True),
        ("enum", _enum_program, 18, True),
        ("trycatch", _trycatch_program, 16, True),
        ("json-fs", _json_runonly_program, 20, False),
    ]
    n = 0
    for family, fn, count, vm_ok in builders:
        for i in range(count):
            n += 1
            src = fn(rng, i)
            cases.append({
                "id": f"valid_{n:04d}",
                "family": family,
                "vm_compatible": vm_ok,
                "tags": ["valid", family],
                "source": src,
            })
    return cases


# ---------------------------------------------------------------------------
# 边界 / 负例
# ---------------------------------------------------------------------------

def _b(cid, category, source, expect_exit, note="", vm_compatible=True, divergence=False, spec_divergence=False):
    return {
        "id": cid, "category": category, "source": source,
        "expect_exit": expect_exit, "note": note, "vm_compatible": vm_compatible,
        "divergence": divergence, "spec_divergence": spec_divergence,
        "tags": ["boundary", category],
    }


def build_boundary():
    cases = []

    # --- 类型错误（cli_code 2）---
    cases += [
        _b("b_type_01", "type-error", 'function main {\n    let x 1 + "2"\n    echo $x\n}\n', 2, "Int+Text 类型错误"),
        _b("b_type_02", "type-error", 'function main {\n    let x 1.5 + 2\n    echo $x\n}\n', 2, "Float+Int 混算"),
        _b("b_type_03", "type-error", 'function main {\n    let s "a"\n    let n 3\n    echo (s + n)\n}\n', 2, "Text+Int 拼接"),
        _b("b_type_04", "type-error", 'function main {\n    let b true\n    echo (b and 1)\n}\n', 2, "and 右操作数非 Bool"),
        _b("b_type_05", "type-error", 'function main {\n    echo (1 == "1")\n}\n', 2, "不同类型比较"),
        _b("b_type_06", "type-error", 'function main {\n    if 5 {\n        echo a\n    }\n}\n', 2, "条件非 Bool"),
        _b("b_type_07", "type-error", 'function main {\n    let x "a"\n    echo (x * 2)\n}\n', 2, "Text 乘法"),
        _b("b_type_08", "type-error", 'function typed n:Int returns:Int {\n    return n\n}\nfunction main {\n    let v typed "bad"\n    echo $v\n}\n', 2, "参数标注类型不符"),
        _b("b_type_09", "type-error", 'function bad returns:Int {\n    return "x"\n}\nfunction main {\n    let v bad\n    echo $v\n}\n', 2, "返回类型不符"),
        _b("b_type_10", "type-error", 'function main {\n    echo (null == 5)\n}\n', 0, "Null 与非 Null 比较返回 false（实现约定，非 TypeError）"),
    ]

    # --- 除零（被 catch，退出 0；未捕获退出 1）---
    cases += [
        _b("b_div_01", "div-zero", 'function main {\n    try {\n        let x 10 / 0\n        echo $x\n    } catch e {\n        echo "int-div-zero"\n    }\n}\n', 0, "Int /0 被捕获"),
        _b("b_div_02", "div-zero", 'function main {\n    try {\n        let x 10 % 0\n        echo $x\n    } catch e {\n        echo "int-mod-zero"\n    }\n}\n', 0, "Int %0 被捕获"),
        _b("b_div_03", "div-zero", 'function main {\n    try {\n        let x 1.0 / 0.0\n        echo $x\n    } catch e {\n        echo "float-div-zero"\n    }\n}\n', 0, "Float /0.0 被捕获"),
        _b("b_div_04", "div-zero", 'function main {\n    try {\n        let x 1.0 % 0.0\n        echo $x\n    } catch e {\n        echo "float-mod-zero"\n    }\n}\n', 0, "Float %0.0 被捕获"),
        _b("b_div_05", "div-zero", 'function main {\n    let x 10 / 0\n    echo $x\n}\n', 1, "未捕获 Int 除零"),
        _b("b_div_06", "div-zero", 'function main {\n    let x 10 % 0\n    echo $x\n}\n', 1, "未捕获 Int 取余除零"),
    ]

    # --- 枚举错误 ---
    cases += [
        _b("b_enum_01", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    let c Color.Red\n    echo (c == Color.Blue)\n}\n', 0, "不同变体相等为 false"),
        _b("b_enum_02", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    let c Color.Red\n    echo (c == 1)\n}\n', 2, "枚举与 Int 比较"),
        _b("b_enum_03", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    echo Color.Missing\n}\n', 0, "规范：未知变体应报 RuntimeError；实现按裸词放行（run/vm 一致，属规范偏差）", spec_divergence=True),
        _b("b_enum_04", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    set Color.Red "x"\n}\n', 2, "枚举值不可写"),
        _b("b_enum_05", "enum", 'enum Color { Red Green Blue }\nfunction tag c:Color returns:Text {\n    return "ok"\n}\nfunction main {\n    let n 5\n    echo (tag n)\n}\n', 2, "枚举标注收到 Int"),
        _b("b_enum_06", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    let c Color.Green\n    match c {\n        case Color.Red { echo r }\n        default { echo other }\n    }\n}\n', 0, "enum match default 分支"),
    ]

    # --- 不可迭代 ---
    cases += [
        _b("b_iter_01", "iterable", 'function main {\n    for x in 5 {\n        echo $x\n    }\n}\n', 2, "Int 不可迭代"),
        _b("b_iter_02", "iterable", 'function main {\n    for x in true {\n        echo $x\n    }\n}\n', 2, "Bool 不可迭代"),
        _b("b_iter_03", "iterable", 'function main {\n    for x in null {\n        echo $x\n    }\n}\n', 2, "Null 不可迭代"),
        _b("b_iter_04", "iterable", 'function main {\n    for x in 1.5 {\n        echo $x\n    }\n}\n', 2, "Float 不可迭代"),
        _b("b_iter_05", "iterable", 'function main {\n    let m collections.map "a" 1\n    for k in m {\n        echo $k\n    }\n}\n', 0, "Map 迭代键"),
        _b("b_iter_06", "iterable", 'function main {\n    for ch in "abc" {\n        echo $ch\n    }\n}\n', 0, "Text 按标量迭代"),
    ]

    # --- 容器越界 / 方法 ---
    cases += [
        _b("b_coll_01", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.get $l 5)\n}\n', 0, "List 越界取默认 null"),
        _b("b_coll_02", "container", 'function main {\n    let l collections.list 1 2\n    collections.set $l 9 3\n}\n', 1, "List 下标越界写"),
        _b("b_coll_03", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.pop $l)\n    echo $l\n}\n', 0, "List pop 弹出末尾元素"),
        _b("b_coll_04", "container", 'function main {\n    let l collections.list 1 2 3\n    echo (collections.get $l 1)\n}\n', 0, "List 正常下标"),
        _b("b_coll_05", "container", 'function main {\n    let m collections.map "a" 1\n    echo (m.get "zz" 42)\n}\n', 0, "Map 缺省值"),
        _b("b_coll_06", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.len $l)\n    echo (collections.len "abc")\n}\n', 0, "len 支持 List/Text"),
        _b("b_coll_07", "container", 'function main {\n    echo (collections.unique 5)\n}\n', 2, "unique 收到非 List"),
        _b("b_coll_08", "container", 'function main {\n    let m collections.map "a" 1\n    echo (collections.keys 5)\n}\n', 2, "keys 收到非 Map"),
    ]

    # --- 递归深度 ---
    cases += [
        _b("b_rec_01", "recursion", 'function deep n:Int returns:Int {\n    if n == 0 {\n        return 0\n    }\n    return (deep (n - 1)) + 1\n}\nfunction main {\n    try {\n        echo (deep 600)\n    } catch e {\n        echo "depth-caught"\n    }\n}\n', 0, "超过 512 深度被捕获"),
        _b("b_rec_02", "recursion", 'function deep n:Int returns:Int {\n    if n == 0 {\n        return 0\n    }\n    return (deep (n - 1)) + 1\n}\nfunction main {\n    echo (deep 300)\n}\n', 0, "限内递归"),
        _b("b_rec_03", "recursion", 'function rec n:Int returns:Int {\n    return (rec (n + 1))\n}\nfunction main {\n    try {\n        rec 0\n    } catch e {\n        echo "unbounded-depth"\n    }\n}\n', 0, "无界递归到深度上限"),
        _b("b_rec_04", "recursion", 'function fact n:Int returns:Int {\n    if n <= 1 {\n        return 1\n    }\n    return n * (fact (n - 1))\n}\nfunction main {\n    echo (fact 10)\n}\n', 0, "阶乘递归"),
    ]

    # --- 整数边界 ---
    cases += [
        _b("b_int_01", "int-boundary", 'function main {\n    let max 9223372036854775807\n    echo "wrap:" (max + 1)\n}\n', 0, "MAX+1 回绕"),
        _b("b_int_02", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo "neg:" (-min)\n}\n', 0, "MIN 一元取负（包装语义）"),
        _b("b_int_03", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo "div:" (min / -1) "mod:" (min % -1)\n}\n', 0, "MIN / -1 与 MIN % -1"),
        _b("b_int_04", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo "mul:" (min * 1) "sub:" (min - 1)\n}\n', 0, "MIN 乘 1 与减 1"),
        _b("b_int_05", "int-boundary", 'function main {\n    let a 9223372036854775807\n    let b a + 1\n    echo "b:" $b "b2:" (b * 1)\n}\n', 0, "回绕后参与运算"),
        _b("b_int_06", "int-boundary", 'function main {\n    echo "mod:" (17 % 5) "neg-mod:" (-17 % 5)\n}\n', 0, "取余符号跟随被除数"),
    ]

    # --- 循环引用显示 / 相等 ---
    cases += [
        _b("b_cyc_01", "cyclic", 'function main {\n    let a collections.list 1\n    collections.push $a $a\n    echo "list:" $a\n    echo "eq:" (a == a)\n}\n', 0, "自环 List 显示与自相等"),
        _b("b_cyc_02", "cyclic", 'function main {\n    let a collections.list 1\n    collections.push $a $a\n    let b collections.list 1\n    collections.push $b $b\n    echo "eq:" (a == b) "self:" (a == a)\n}\n', 0, "两个同构环相等性"),
        _b("b_cyc_03", "cyclic", 'function main {\n    let m collections.map "self" 1\n    collections.set $m "self" $m\n    echo "map:" $m\n}\n', 0, "自环 Map 显示"),
        _b("b_cyc_04", "cyclic", 'class Box {\n    field ref Any\n    constructor r:Any {\n        set self.ref r\n    }\n}\nfunction main {\n    let b Box null\n    set b.ref b\n    echo "self:" (b == b)\n    echo $b\n}\n', 0, "自环 Object 显示与自相等"),
    ]

    # --- json 循环（仅 run 后端）---
    cases += [
        _b("b_json_01", "json-cycle", 'import std.json\nfunction main {\n    let a collections.list 1\n    collections.push $a $a\n    try {\n        json.stringify $a\n    } catch e {\n        echo "json-cycle-caught"\n    }\n}\n', 0, "环 List 序列化抛错被捕获", False),
        _b("b_json_02", "json-cycle", 'import std.json\nfunction main {\n    let m collections.map "self" 1\n    collections.set $m "self" $m\n    try {\n        json.stringify $m\n    } catch e {\n        echo "json-map-cycle-caught"\n    }\n}\n', 0, "环 Map 序列化抛错", False),
        _b("b_json_03", "json", 'import std.json\nfunction main {\n    try {\n        json.parse "{broken"\n    } catch e {\n        echo "json-parse-error"\n    }\n}\n', 0, "非法 JSON 文本", False),
    ]

    # --- 未定义 / 不可变绑定 ---
    cases += [
        _b("b_bind_01", "binding", 'function main {\n    echo $missing_var\n}\n', 0, "读取未定义变量：run 侧按空/Null，VM 报未定义（分叉）", divergence=True),
        _b("b_bind_02", "binding", 'function main {\n    set missing_var 1\n}\n', 1, "set 未定义变量"),
        _b("b_bind_03", "binding", 'function main {\n    const fixed 1\n    set fixed 2\n}\n', 1, "set 不可变常量（运行时错误 cli 1）"),
        _b("b_bind_04", "binding", 'function main {\n    set status 5\n}\n', 1, "status 只读（运行时错误 cli 1）"),
        _b("b_bind_05", "binding", 'class Half {\n    field x Int\n    constructor x:Int {\n        set self.x x\n    }\n}\nfunction main {\n    let h Half 1\n    echo $h.y\n}\n', 1, "未初始化字段读取"),
    ]

    # --- 标准库错误路径（run 后端）---
    cases += [
        _b("b_std_01", "stdlib", 'function main {\n    let r collections.range 1 1000002\n}\n', 1, "range 跨度超 100 万报错", False),
        _b("b_std_02", "stdlib", 'function main {\n    let s "a,b,,c"\n    let parts s.split ","\n    echo (parts.len)\n}\n', 0, "split 空段"),
        _b("b_std_03", "stdlib", 'function main {\n    echo (text.split "abc" "")\n}\n', 0, "空分隔符拆单字符"),
        _b("b_std_04", "stdlib", 'function main {\n    echo (text.trim 5)\n}\n', 0, "text.trim 收到 Int：run 转文本，VM 报 TypeError（分叉）", divergence=True),
        _b("b_std_05", "stdlib", 'function main {\n    echo (collections.get null "k")\n}\n', 2, "get 收到 null（TypeError）"),
        _b("b_std_06", "stdlib", 'function main {\n    let r collections.range 5 1\n}\n', 0, "反向 range 为空"),
        _b("b_std_07", "stdlib", 'function main {\n    let m collections.map "a"\n    echo $m\n}\n', 0, "Map 奇数尾参对应 null"),
        _b("b_std_08", "stdlib", 'function main {\n    echo ("abc".join "-")\n}\n', 2, "Text 误用 List.join"),
    ]

    # --- 补充类型错误 ---
    cases += [
        _b("b_type_11", "type-error", 'function main {\n    let l collections.list 1\n    echo (l + "x")\n}\n', 2, "List 与 Text 相加"),
        _b("b_type_12", "type-error", 'function main {\n    echo (3.5 - 3)\n}\n', 2, "Float 与 Int 相减"),
        _b("b_type_13", "type-error", 'function main {\n    echo ("a" < 5)\n}\n', 2, "Text 与 Int 大小比较"),
        _b("b_type_14", "type-error", 'function main {\n    let x null\n    echo (x.foo)\n}\n', 1, "null 成员访问"),
        _b("b_type_15", "type-error", 'function main {\n    echo (true + 1)\n}\n', 2, "Bool 加法"),
        _b("b_type_16", "type-error", 'function main {\n    let m collections.map "a" 1\n    echo (m + 2)\n}\n', 2, "Map 算术"),
    ]

    # --- 补充容器错误 ---
    cases += [
        _b("b_coll_09", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.get $l -1)\n}\n', 0, "负下标：run 取默认 null，VM 报 TypeError（分叉）", divergence=True),
        _b("b_coll_10", "container", 'function main {\n    let l collections.list 1 2\n    collections.push 5 6\n}\n', 2, "push 第一参非 List"),
        _b("b_coll_11", "container", 'function main {\n    echo (collections.len null)\n}\n', 0, "len(null)：run 侧返回 4，VM 报 TypeError（分叉）", divergence=True),
        _b("b_coll_12", "container", 'function main {\n    let m collections.map "a" 1\n    echo (m.get 5)\n}\n', 0, "Map 非 Text 键：run 转文本，VM 报 TypeError（分叉）", divergence=True),
        _b("b_coll_13", "container", 'function main {\n    let l collections.list 1 2\n    echo (l.keys)\n}\n', 1, "List 误用 Map.keys（未知成员运行时错误）"),
        _b("b_coll_14", "container", 'function main {\n    let m collections.map "a" 1\n    echo (m.first)\n}\n', 1, "Map 误用 List.first（未知成员运行时错误）"),
        _b("b_coll_15", "container", 'function main {\n    let l collections.list "x" "y"\n    echo (l.join ",")\n}\n', 0, "List.join 正常"),
    ]

    # --- 补充递归 ---
    cases += [
        _b("b_rec_05", "recursion", 'function isEven n:Int returns:Bool {\n    if n == 0 {\n        return true\n    }\n    return (isOdd (n - 1))\n}\nfunction isOdd n:Int returns:Bool {\n    if n == 0 {\n        return false\n    }\n    return (isEven (n - 1))\n}\nfunction main {\n    echo (isEven 10)\n}\n', 0, "互递归"),
        _b("b_rec_06", "recursion", 'function outer n:Int {\n    function inner x:Int returns:Int {\n        return x + 1\n    }\n    echo (inner n)\n}\nfunction main {\n    outer 7\n}\n', 0, "嵌套函数调用（VM 子集不支持嵌套函数命令）", False),
    ]

    # --- 补充整数边界 ---
    cases += [
        _b("b_int_07", "int-boundary", 'function main {\n    echo (-7 / 2) (-7 % 2)\n}\n', 0, "负数除方向零截断"),
        _b("b_int_08", "int-boundary", 'function main {\n    echo (9223372036854775807 - 1)\n}\n', 0, "MAX-1"),
        _b("b_int_09", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo (min + 1) (min - 1)\n}\n', 0, "MIN 相邻值"),
        _b("b_int_10", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo $min\n}\n', 0, "MIN 字面量经表达式构造"),
        _b("b_int_11", "int-boundary", 'function main {\n    let a 1000000\n    let b 1000000\n    echo (a * b)\n}\n', 0, "大乘积回绕"),
        _b("b_int_12", "int-boundary", 'function main {\n    echo (7 / 2) (7 % 2) (-7 / 2) (-7 % 2)\n}\n', 0, "整除与取余对照"),
    ]

    # --- 补充循环引用 ---
    cases += [
        _b("b_cyc_05", "cyclic", 'function main {\n    let a collections.list 1\n    let m collections.map "ref" $a\n    collections.push $a $m\n    echo "eq:" (a == a) "self-map:" (m == m)\n}\n', 0, "List/Map 交叉环"),
        _b("b_cyc_06", "cyclic", 'function main {\n    let a collections.list 1\n    collections.push $a $a\n    let b collections.list 2\n    collections.push $b $b\n    echo "diff:" (a == b)\n}\n', 0, "不同构环不相等"),
        _b("b_cyc_07", "cyclic", 'function build {\n    let l collections.list 1\n    return l\n}\nfunction main {\n    let x build\n    collections.push $x $x\n    echo (x == x)\n}\n', 0, "工厂函数内建环"),
    ]

    # --- 补充绑定 / 作用域 ---
    cases += [
        _b("b_bind_06", "binding", 'function main {\n    let x 10\n    if true {\n        let x 20\n        echo "inner:" $x\n    }\n    echo "outer:" $x\n}\n', 0, "块遮蔽"),
        _b("b_bind_07", "binding", 'function main {\n    let x 1\n    let x 2\n    echo $x\n}\n', 1, "同块重复声明：run cli 1，VM cli 2（分叉）", divergence=True),
        _b("b_bind_08", "binding", 'function f n:Int returns:Int {\n    let n 5\n    return n\n}\nfunction main {\n    echo (f 1)\n}\n', 1, "参数与局部同名：run 报重复声明，VM 放行（分叉）", divergence=True),
    ]

    # --- 补充运行时错误 ---
    cases += [
        _b("b_run_01", "runtime", 'function main {\n    throw "boom"\n}\n', 1, "未捕获文本错误"),
        _b("b_run_02", "runtime", 'function main {\n    try {\n        throw "inner"\n    } catch e {\n        echo "msg:" $e.message "code:" $e.code\n    }\n}\n', 0, "catch 错误对象字段"),
        _b("b_run_03", "runtime", 'function classify n:Int returns:Text {\n    match n {\n        case 1 { return "one" }\n        default { return "other" }\n    }\n}\nfunction main {\n    echo (classify 9)\n}\n', 0, "match default 兜底"),
        _b("b_run_04", "runtime", 'class C {\n    field x Int\n}\nfunction main {\n    let c C\n    echo $c.x\n}\n', 1, "无构造器字段未初始化"),
        _b("b_run_05", "runtime", 'function main {\n    let x null\n    echo (x.foo 1)\n}\n', 1, "null 方法调用"),
        _b("b_run_06", "runtime", 'function main {\n    let l collections.list 1 2\n    echo (l.missing 3)\n}\n', 1, "List 未知方法"),
        _b("b_run_07", "runtime", 'function main {\n    let m collections.map "a" 1\n    echo (m.missing)\n}\n', 1, "Map 未知成员"),
        _b("b_run_08", "runtime", 'function main {\n    echo ("abc".missing)\n}\n', 1, "Text 未知方法"),
        _b("b_std_09", "stdlib", 'function main {\n    let l collections.list 0\n    echo (l.len)\n}\n', 0, "单元素 List 构造"),
        _b("b_std_10", "stdlib", 'function main {\n    let m collections.map "a" 1\n    echo (m.len)\n}\n', 0, "单键 Map 构造"),
    ]

    return cases


def write_cases():
    vdir = CASES / "lang" / "valid"
    bdir = CASES / "lang" / "boundary"
    vdir.mkdir(parents=True, exist_ok=True)
    bdir.mkdir(parents=True, exist_ok=True)

    valid = build_valid()
    boundary = build_boundary()

    for c in valid:
        (vdir / f"{c['id']}.mynux").write_text(c["source"], encoding="utf-8", newline="\n")
    for c in boundary:
        (bdir / f"{c['id']}.mynux").write_text(c["source"], encoding="utf-8", newline="\n")

    vmanifest = [{k: v for k, v in c.items() if k != "source"} for c in valid]
    bmanifest = [{k: v for k, v in c.items() if k != "source"} for c in boundary]
    (vdir / "manifest.json").write_text(json.dumps(vmanifest, ensure_ascii=False, indent=2), encoding="utf-8")
    (bdir / "manifest.json").write_text(json.dumps(bmanifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return valid, boundary


if __name__ == "__main__":
    v, b = write_cases()
    print(f"valid={len(v)} boundary={len(b)}")
