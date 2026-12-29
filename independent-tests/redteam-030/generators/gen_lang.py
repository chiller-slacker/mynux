# -*- coding: utf-8 -*-
"""
类②生成器：tree(run) vs 字节码 VM 差分（全新固定种子）。

有效纯语言程序（≥200）：覆盖 0.3 type/interface/extends/implements/enum/循环/异常/
容器/Unicode/闭包/递归。
系统边界用例（≥100）：类型错误、除零、枚举错误、不可迭代、容器越界、递归深度、
整数边界、循环引用 repr/eq、json 循环、绑定与作用域、标准库错误路径。

vm_compatible=False 的用例（闭包/json/fs/process 等 VM 子集外能力）在 VM 侧单列 SKIP，
不计失败。
"""
import random
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import SEED_LANG_VALID, SEED_LANG_BOUNDARY, CASES  # noqa: E402


# ---------------------------------------------------------------------------
# 有效程序片段
# ---------------------------------------------------------------------------

def _arith(rng):
    a = rng.randint(-40, 40)
    b = rng.randint(1, 40) * rng.choice([1, -1])
    op = rng.choice(["+", "-", "*"])
    cmp_op = rng.choice(["<", ">", "<=", ">=", "==", "!="])
    return f'''function main {{
    let x {a} {op} {b}
    let flag {a} {cmp_op} {b}
    let rem {a} % {abs(b)}
    echo "v:" $x "cmp:" $flag "mod:" $rem
    echo "bool:" (true and false or true) "not:" (not false)
}}
'''


def _recursion(rng):
    n = rng.randint(5, 13)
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


def _closure(rng):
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


def _list(rng):
    vals = [rng.randint(0, 30) for _ in range(rng.randint(3, 6))]
    lit = " ".join(str(v) for v in vals)
    target = rng.randint(0, 30)
    return f'''function main {{
    let nums collections.list {lit}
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


def _map(rng):
    pairs = [("k" + str(i), rng.randint(1, 50)) for i in range(rng.randint(2, 4))]
    lit = " ".join(f'"{k}" {v}' for k, v in pairs)
    probe = pairs[0][0]
    return f'''function main {{
    let m collections.map {lit}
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


def _text(rng):
    words = ["apple", "中文字", "Hello World", "abc-123", "😀🙂🙃", "  pad  ", "a,b,,c"]
    w = rng.choice(words)
    sep = rng.choice([",", "-", ""])
    return f'''function main {{
    let s "{w}"
    echo "len:" (s.len) "trim:" (s.trim) "lower:" (s.lower) "upper:" (s.upper)
    echo "contains:" (s.contains "a") "split:" (s.split "{sep}")
    echo "lines:" (text.lines "l1\\nl2")
    let chars s.split ""
    echo "chars:" $chars
    for ch in s {{
        echo "ch:" $ch
    }}
}}
'''


def _loop(rng):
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


def _class(rng):
    name = rng.choice(["Ann", "Bob", "Cai", "Duo", "Eva"])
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
    field age Int
    constructor name:Text age:Int {{
        set self.name name
        set self.age age
    }}
    method speak words:Text returns:Text {{
        return words + "!"
    }}
    method greet words:Text returns:Text {{
        return self.name + ":" + words
    }}
}}

function main {{
    let d Dog "{name}" {age}
    echo "name:" (d.name)
    echo "speak:" (d.speak "woof")
    echo "greet:" (d.greet "hi")
}}
'''


def _enum(rng):
    v = rng.choice(["Red", "Green", "Blue"])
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


def _trycatch(rng):
    return '''function risky n:Int returns:Int {
    if n < 0 {
        throw "negative"
    }
    return n * 2
}

function main {
    try {
        echo "risky:" (risky 5)
    } catch e {
        echo "caught:" $e.message
    }
    try {
        let bad 1 + "2"
        echo $bad
    } catch e {
        echo "type-caught:" $e.code
    }
    try {
        let z 10 / 0
        echo $z
    } catch e {
        echo "div-caught"
    }
}
'''


def _struct(rng):
    return '''type Age Int
type Years Age

interface Named {
    method name returns:Text
}

interface Speaker extends Named {
    method speak words:Text returns:Text
}

class Animal {
    field name Text
    constructor name:Text {
        set self.name name
    }
    method name returns:Text {
        return self.name
    }
}

class Dog extends Animal implements Speaker {
    method speak words:Text returns:Text {
        return words
    }
}

enum Color { Red Green Blue }

function describe a:Animal returns:Text {
    return a.name
}

function main {
    let age:Years 7
    let d Dog "Fido"
    echo "age:" $age "name:" (describe $d) "speak:" (d.speak "woof")
    let c Color.Green
    echo "enum:" $c
}
'''


def _unicode(rng):
    picks = ["你好世界", "emoji 😀🙂 end", "日本語 テスト", "한글", "全角ＡＢＣ", "mix 中 a 1"]
    s = rng.choice(picks)
    return f'''function main {{
    let s "{s}"
    echo "len:" (s.len)
    echo "contains:" (s.contains "a")
    for ch in s {{
        echo "ch:" $ch
    }}
    let parts s.split " "
    echo "parts:" $parts
    echo "join:" (parts.join "-")
}}
'''


def _json_runonly(rng):
    return '''function main {
    let j json.parse "{\\"name\\":\\"Mynux\\",\\"tags\\":[\\"linux\\",\\"command\\"],\\"n\\":2.5}"
    echo "name:" $j.name "tag:" (collections.get $j.tags 0)
    echo "json:" (json.stringify $j)
    let m collections.map "a" 1 "b" 2
    echo "map-json:" (json.stringify $m)
}
'''


def build_valid():
    rng = random.Random(SEED_LANG_VALID)
    cases = []
    builders = [
        ("arith", _arith, 24, True),
        ("recursion", _recursion, 18, True),
        ("closure", _closure, 14, False),
        ("list", _list, 22, True),
        ("map", _map, 20, True),
        ("text", _text, 20, True),
        ("loop", _loop, 18, True),
        ("class", _class, 18, True),
        ("enum", _enum, 16, True),
        ("trycatch", _trycatch, 14, True),
        ("struct", _struct, 16, True),
        ("unicode", _unicode, 12, True),
        ("json-runonly", _json_runonly, 14, False),
    ]
    n = 0
    for family, fn, count, vm_ok in builders:
        for i in range(count):
            n += 1
            cases.append({
                "id": f"valid_{n:04d}",
                "family": family,
                "vm_compatible": vm_ok,
                "expect_exit": 0,
                "tags": ["valid", family],
                "source": fn(rng),
            })
    return cases


# ---------------------------------------------------------------------------
# 边界 / 负例
# ---------------------------------------------------------------------------

def _b(cid, category, source, expect_exit, note="", vm_compatible=True):
    return {
        "id": cid, "category": category, "source": source,
        "expect_exit": expect_exit, "note": note, "vm_compatible": vm_compatible,
        "tags": ["boundary", category],
    }


def build_boundary():
    cases = []

    # 类型错误（cli 2）
    cases += [
        _b("b_type_01", "type-error", 'function main {\n    let x 1 + "2"\n    echo $x\n}\n', 2, "Int+Text"),
        _b("b_type_02", "type-error", 'function main {\n    let x 1.5 + 2\n    echo $x\n}\n', 2, "Float+Int"),
        _b("b_type_03", "type-error", 'function main {\n    let s "a"\n    let n 3\n    echo (s + n)\n}\n', 2, "Text+Int"),
        _b("b_type_04", "type-error", 'function main {\n    let b true\n    echo (b and 1)\n}\n', 2, "and 右操作数非 Bool"),
        _b("b_type_05", "type-error", 'function main {\n    echo (1 == "1")\n}\n', 2, "不同类型比较"),
        _b("b_type_06", "type-error", 'function main {\n    if 5 {\n        echo a\n    }\n}\n', 2, "条件非 Bool"),
        _b("b_type_07", "type-error", 'function main {\n    let x "a"\n    echo (x * 2)\n}\n', 2, "Text 乘法"),
        _b("b_type_08", "type-error", 'function typed n:Int returns:Int {\n    return n\n}\nfunction main {\n    let v typed "bad"\n    echo $v\n}\n', 2, "参数标注类型不符"),
        _b("b_type_09", "type-error", 'function bad returns:Int {\n    return "x"\n}\nfunction main {\n    let v bad\n    echo $v\n}\n', 2, "返回类型不符"),
        _b("b_type_10", "type-error", 'function main {\n    echo (null == 5)\n}\n', 0, "Null 与非 Null 比较为 false（实现约定）"),
        _b("b_type_11", "type-error", 'function main {\n    let l collections.list 1\n    echo (l + "x")\n}\n', 2, "List 与 Text 相加"),
        _b("b_type_12", "type-error", 'function main {\n    echo (3.5 - 3)\n}\n', 2, "Float 与 Int 相减"),
        _b("b_type_13", "type-error", 'function main {\n    echo ("a" < 5)\n}\n', 2, "Text 与 Int 比较"),
        _b("b_type_14", "type-error", 'function main {\n    let x null\n    echo (x.foo)\n}\n', 1, "null 成员访问"),
        _b("b_type_15", "type-error", 'function main {\n    echo (true + 1)\n}\n', 2, "Bool 加法"),
        _b("b_type_16", "type-error", 'function main {\n    let m collections.map "a" 1\n    echo (m + 2)\n}\n', 2, "Map 算术"),
        _b("b_type_17", "type-error", 'function main {\n    echo (1.5 == 1)\n}\n', 2, "Float 与 Int 相等比较"),
        _b("b_type_18", "type-error", 'function main {\n    let l collections.list 1\n    echo (l == "x")\n}\n', 2, "List 与 Text 相等"),
    ]

    # 除零
    cases += [
        _b("b_div_01", "div-zero", 'function main {\n    try {\n        let x 10 / 0\n        echo $x\n    } catch e {\n        echo "int-div-zero"\n    }\n}\n', 0, "Int /0 被捕获"),
        _b("b_div_02", "div-zero", 'function main {\n    try {\n        let x 10 % 0\n        echo $x\n    } catch e {\n        echo "int-mod-zero"\n    }\n}\n', 0, "Int %0 被捕获"),
        _b("b_div_03", "div-zero", 'function main {\n    try {\n        let x 1.0 / 0.0\n        echo $x\n    } catch e {\n        echo "float-div-zero"\n    }\n}\n', 0, "Float /0.0 被捕获"),
        _b("b_div_04", "div-zero", 'function main {\n    try {\n        let x 1.0 % 0.0\n        echo $x\n    } catch e {\n        echo "float-mod-zero"\n    }\n}\n', 0, "Float %0.0 被捕获"),
        _b("b_div_05", "div-zero", 'function main {\n    let x 10 / 0\n    echo $x\n}\n', 1, "未捕获 Int 除零"),
        _b("b_div_06", "div-zero", 'function main {\n    let x 10 % 0\n    echo $x\n}\n', 1, "未捕获 Int 取余除零"),
        _b("b_div_07", "div-zero", 'function main {\n    let x 1.0 / 0.0\n    echo $x\n}\n', 1, "未捕获 Float 除零"),
        _b("b_div_08", "div-zero", 'function main {\n    try {\n        let x 7 / (3 - 3)\n        echo $x\n    } catch e {\n        echo "caught"\n    }\n}\n', 0, "表达式除零被捕获"),
    ]

    # 枚举错误
    cases += [
        _b("b_enum_01", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    let c Color.Red\n    echo (c == Color.Blue)\n}\n', 0, "不同变体相等为 false"),
        _b("b_enum_02", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    echo (Color.Red == 1)\n}\n', 2, "枚举与 Int 比较"),
        _b("b_enum_03", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    try {\n        let bad Color.Missing\n        echo "no-throw"\n    } catch e {\n        echo "unknown-variant"\n    }\n}\n', 0, "未知变体在表达式上下文可捕获"),
        _b("b_enum_04", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    set Color.Red "x"\n}\n', 2, "枚举值不可写"),
        _b("b_enum_05", "enum", 'enum Color { Red Green Blue }\nfunction tag c:Color returns:Text {\n    return "ok"\n}\nfunction main {\n    let n 5\n    echo (tag n)\n}\n', 2, "枚举标注收到 Int"),
        _b("b_enum_06", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    let c Color.Green\n    match c {\n        case Color.Red { echo r }\n        default { echo other }\n    }\n}\n', 0, "enum match default 分支"),
        _b("b_enum_07", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    let c Color.Red\n    echo (c == "Red")\n}\n', 2, "枚举与 Text 比较"),
        _b("b_enum_08", "enum", 'enum A { X }\nenum B { X }\nfunction main {\n    echo (A.X == B.X)\n}\n', 0, "同名变体跨枚举不相等（按枚举名+变体比较）"),
        _b("b_enum_09", "enum", 'enum Color { Red Green Blue }\nfunction main {\n    echo Color.Missing\n}\n', 1, "未捕获未知变体 → 运行时错误 exit 1"),
    ]

    # 不可迭代
    cases += [
        _b("b_iter_01", "iterable", 'function main {\n    for x in 5 {\n        echo $x\n    }\n}\n', 2, "Int 不可迭代"),
        _b("b_iter_02", "iterable", 'function main {\n    for x in true {\n        echo $x\n    }\n}\n', 2, "Bool 不可迭代"),
        _b("b_iter_03", "iterable", 'function main {\n    for x in null {\n        echo $x\n    }\n}\n', 2, "Null 不可迭代"),
        _b("b_iter_04", "iterable", 'function main {\n    for x in 1.5 {\n        echo $x\n    }\n}\n', 2, "Float 不可迭代"),
        _b("b_iter_05", "iterable", 'function main {\n    let m collections.map "a" 1\n    for k in m {\n        echo $k\n    }\n}\n', 0, "Map 迭代键"),
        _b("b_iter_06", "iterable", 'function main {\n    for ch in "abc" {\n        echo $ch\n    }\n}\n', 0, "Text 按标量迭代"),
    ]

    # 容器
    cases += [
        _b("b_coll_01", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.get $l 5)\n}\n', 0, "List 越界取默认 null"),
        _b("b_coll_02", "container", 'function main {\n    let l collections.list 1 2\n    collections.set $l 9 3\n}\n', 1, "List 下标越界写"),
        _b("b_coll_03", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.pop $l)\n    echo $l\n}\n', 0, "List pop 末尾"),
        _b("b_coll_04", "container", 'function main {\n    let l collections.list 1 2 3\n    echo (collections.get $l 1)\n}\n', 0, "List 正常下标"),
        _b("b_coll_05", "container", 'function main {\n    let m collections.map "a" 1\n    echo (m.get "zz" 42)\n}\n', 0, "Map 缺省值"),
        _b("b_coll_06", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.len $l)\n    echo (collections.len "abc")\n}\n', 0, "len List/Text"),
        _b("b_coll_07", "container", 'function main {\n    echo (collections.unique 5)\n}\n', 2, "unique 非 List"),
        _b("b_coll_08", "container", 'function main {\n    let m collections.map "a" 1\n    echo (collections.keys 5)\n}\n', 2, "keys 非 Map"),
        _b("b_coll_09", "container", 'function main {\n    let l collections.list 1 2\n    echo (collections.get $l -1)\n}\n', 0, "负下标取默认 null"),
        _b("b_coll_10", "container", 'function main {\n    let l collections.list 1 2\n    collections.push 5 6\n}\n', 2, "push 第一参非 List"),
        _b("b_coll_11", "container", 'function main {\n    echo (collections.len null)\n}\n', 0, "len(null) 两端一致宽松"),
        _b("b_coll_12", "container", 'function main {\n    let m collections.map "a" 1\n    echo (m.get 5)\n}\n', 0, "Map 非 Text 键两端一致返回 null"),
        _b("b_coll_13", "container", 'function main {\n    let l collections.list 1 2\n    echo (l.keys)\n}\n', 1, "List 误用 Map.keys"),
        _b("b_coll_14", "container", 'function main {\n    let m collections.map "a" 1\n    echo (m.first)\n}\n', 1, "Map 误用 List.first"),
        _b("b_coll_15", "container", 'function main {\n    let l collections.list "x" "y"\n    echo (l.join ",")\n}\n', 0, "List.join 正常"),
    ]

    # 递归深度
    cases += [
        _b("b_rec_01", "recursion", 'function deep n:Int returns:Int {\n    if n == 0 {\n        return 0\n    }\n    return (deep (n - 1)) + 1\n}\nfunction main {\n    try {\n        echo (deep 600)\n    } catch e {\n        echo "depth-caught"\n    }\n}\n', 0, "超 512 深度被捕获"),
        _b("b_rec_02", "recursion", 'function deep n:Int returns:Int {\n    if n == 0 {\n        return 0\n    }\n    return (deep (n - 1)) + 1\n}\nfunction main {\n    echo (deep 300)\n}\n', 0, "限内递归"),
        _b("b_rec_03", "recursion", 'function rec n:Int returns:Int {\n    return (rec (n + 1))\n}\nfunction main {\n    try {\n        rec 0\n    } catch e {\n        echo "unbounded-depth"\n    }\n}\n', 0, "无界递归到上限"),
        _b("b_rec_04", "recursion", 'function fact n:Int {\n    if n <= 1 {\n        return 1\n    }\n    return n * (fact (n - 1))\n}\nfunction main {\n    echo (fact 10)\n}\n', 0, "阶乘递归"),
        _b("b_rec_05", "recursion", 'function isEven n:Int returns:Bool {\n    if n == 0 {\n        return true\n    }\n    return (isOdd (n - 1))\n}\nfunction isOdd n:Int returns:Bool {\n    if n == 0 {\n        return false\n    }\n    return (isEven (n - 1))\n}\nfunction main {\n    echo (isEven 10)\n}\n', 0, "互递归"),
        _b("b_rec_06", "recursion", 'function outer n:Int {\n    function inner x:Int returns:Int {\n        return x + 1\n    }\n    echo (inner n)\n}\nfunction main {\n    outer 7\n}\n', 0, "嵌套函数调用", False),
    ]

    # 整数边界
    cases += [
        _b("b_int_01", "int-boundary", 'function main {\n    let max 9223372036854775807\n    echo "wrap:" (max + 1)\n}\n', 0, "MAX+1 回绕"),
        _b("b_int_02", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo "neg:" (-min)\n}\n', 0, "MIN 一元取负"),
        _b("b_int_03", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo "div:" (min / -1) "mod:" (min % -1)\n}\n', 0, "MIN / -1 与 MIN % -1"),
        _b("b_int_04", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo "mul:" (min * 1) "sub:" (min - 1)\n}\n', 0, "MIN 乘 1 与减 1"),
        _b("b_int_05", "int-boundary", 'function main {\n    let a 9223372036854775807\n    let b a + 1\n    echo "b:" $b "b2:" (b * 1)\n}\n', 0, "回绕后参与运算"),
        _b("b_int_06", "int-boundary", 'function main {\n    echo "mod:" (17 % 5) "neg-mod:" (-17 % 5)\n}\n', 0, "取余符号跟随被除数"),
        _b("b_int_07", "int-boundary", 'function main {\n    echo (-7 / 2) (-7 % 2)\n}\n', 0, "负数除向零截断"),
        _b("b_int_08", "int-boundary", 'function main {\n    echo (9223372036854775807 - 1)\n}\n', 0, "MAX-1"),
        _b("b_int_09", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo (min + 1) (min - 1)\n}\n', 0, "MIN 相邻值"),
        _b("b_int_10", "int-boundary", 'function main {\n    let min (0 - 9223372036854775807 - 1)\n    echo $min\n}\n', 0, "MIN 经表达式构造"),
        _b("b_int_11", "int-boundary", 'function main {\n    let a 1000000\n    let b 1000000\n    echo (a * b)\n}\n', 0, "大乘积回绕"),
        _b("b_int_12", "int-boundary", 'function main {\n    echo (7 / 2) (7 % 2) (-7 / 2) (-7 % 2)\n}\n', 0, "整除与取余对照"),
    ]

    # 循环引用
    cases += [
        _b("b_cyc_01", "cyclic", 'function main {\n    let a collections.list 1\n    collections.push $a $a\n    echo "list:" $a\n    echo "eq:" (a == a)\n}\n', 0, "自环 List 显示与自相等"),
        _b("b_cyc_02", "cyclic", 'function main {\n    let a collections.list 1\n    collections.push $a $a\n    let b collections.list 1\n    collections.push $b $b\n    echo "eq:" (a == b) "self:" (a == a)\n}\n', 0, "两个同构环相等性"),
        _b("b_cyc_03", "cyclic", 'function main {\n    let m collections.map "self" 1\n    collections.set $m "self" $m\n    echo "map:" $m\n}\n', 0, "自环 Map 显示"),
        _b("b_cyc_04", "cyclic", 'class Box {\n    field ref Any\n    constructor r:Any {\n        set self.ref r\n    }\n}\nfunction main {\n    let b Box null\n    set b.ref b\n    echo "self:" (b == b)\n    echo $b\n}\n', 0, "自环 Object 显示与自相等"),
        _b("b_cyc_05", "cyclic", 'function main {\n    let a collections.list 1\n    let m collections.map "ref" $a\n    collections.push $a $m\n    echo "eq:" (a == a) "self-map:" (m == m)\n}\n', 0, "List/Map 交叉环"),
        _b("b_cyc_06", "cyclic", 'function main {\n    let a collections.list 1\n    collections.push $a $a\n    let b collections.list 2\n    collections.push $b $b\n    echo "diff:" (a == b)\n}\n', 0, "不同构环不相等"),
        _b("b_cyc_07", "cyclic", 'function make {\n    let l collections.list 1\n    return l\n}\nfunction main {\n    let x make\n    collections.push $x $x\n    echo (x == x)\n}\n', 0, "工厂函数内建环"),
        _b("b_cyc_08", "cyclic", 'function main {\n    let a collections.list 1\n    let b collections.list 2\n    collections.push $a $b\n    collections.push $b $a\n    echo "a:" $a "b:" $b "eq:" (a == a)\n}\n', 0, "双节点环"),
    ]

    # json 循环（run 后端）
    cases += [
        _b("b_json_01", "json-cycle", 'import std.json\nfunction main {\n    let a collections.list 1\n    collections.push $a $a\n    try {\n        json.stringify $a\n    } catch e {\n        echo "json-cycle-caught"\n    }\n}\n', 0, "环 List 序列化抛错被捕获", False),
        _b("b_json_02", "json-cycle", 'import std.json\nfunction main {\n    let m collections.map "self" 1\n    collections.set $m "self" $m\n    try {\n        json.stringify $m\n    } catch e {\n        echo "json-map-cycle-caught"\n    }\n}\n', 0, "环 Map 序列化抛错", False),
        _b("b_json_03", "json", 'import std.json\nfunction main {\n    try {\n        json.parse "{broken"\n    } catch e {\n        echo "json-parse-error"\n    }\n}\n', 0, "非法 JSON 文本", False),
        _b("b_json_04", "json", 'import std.json\nfunction main {\n    let j json.parse "{\\"n\\": 3}"\n    echo (json.stringify $j true)\n}\n', 0, "pretty 序列化", False),
    ]

    # 绑定 / 作用域
    cases += [
        _b("b_bind_01", "binding", 'function main {\n    echo $missing_var\n}\n', 0, "未定义变量两端均按空/Null 处理"),
        _b("b_bind_02", "binding", 'function main {\n    set missing_var 1\n}\n', 1, "set 未定义变量"),
        _b("b_bind_03", "binding", 'function main {\n    const fixed 1\n    set fixed 2\n}\n', 1, "set 不可变常量"),
        _b("b_bind_04", "binding", 'function main {\n    set status 5\n}\n', 1, "status 只读"),
        _b("b_bind_05", "binding", 'class Half {\n    field x Int\n    constructor x:Int {\n        set self.x x\n    }\n}\nfunction main {\n    let h Half 1\n    echo $h.y\n}\n', 1, "未初始化字段读取"),
        _b("b_bind_06", "binding", 'function main {\n    let x 10\n    if true {\n        let x 20\n        echo "inner:" $x\n    }\n    echo "outer:" $x\n}\n', 0, "块遮蔽"),
        _b("b_bind_07", "binding", 'function main {\n    let x 1\n    let x 2\n    echo $x\n}\n', 1, "同块重复声明：两端运行时错误 cli 1"),
        _b("b_bind_08", "binding", 'function f n:Int returns:Int {\n    return n\n}\nfunction main {\n    echo (f 1)\n}\n', 0, "参数绑定"),
        _b("b_bind_09", "binding", 'function main {\n    let x 1\n    set x x + 1\n    echo $x\n}\n', 0, "set 可变绑定"),
        _b("b_bind_10", "binding", 'function main {\n    const p 9\n    echo $p\n}\n', 0, "const 读取"),
        _b("b_bind_11", "binding", 'function main {\n    let x 42\n    echo x\n    echo $x\n}\n', 0, "裸标识符按字面词，run/vm 输出一致"),
    ]

    # 标准库错误路径
    cases += [
        _b("b_std_01", "stdlib", 'function main {\n    let r collections.range 1 1000002\n}\n', 1, "range 跨度超 100 万报错", False),
        _b("b_std_02", "stdlib", 'function main {\n    let s "a,b,,c"\n    let parts s.split ","\n    echo (parts.len)\n}\n', 0, "split 空段"),
        _b("b_std_03", "stdlib", 'function main {\n    echo (text.split "abc" "")\n}\n', 0, "空分隔符拆单字符"),
        _b("b_std_04", "stdlib", 'function main {\n    echo (text.trim 5)\n}\n', 2, "text.trim 收到非 Text → TypeError cli 2"),
        _b("b_std_05", "stdlib", 'function main {\n    echo (collections.get null "k")\n}\n', 2, "get 收到 null"),
        _b("b_std_06", "stdlib", 'function main {\n    let r collections.range 5 1\n}\n', 0, "反向 range 为空"),
        _b("b_std_07", "stdlib", 'function main {\n    let m collections.map "a"\n    echo $m\n}\n', 0, "Map 奇数尾参对应 null"),
        _b("b_std_08", "stdlib", 'function main {\n    echo ("abc".join "-")\n}\n', 2, "Text 误用 List.join"),
        _b("b_std_09", "stdlib", 'function main {\n    let l collections.list 0\n    echo (l.len)\n}\n', 0, "单元素 List"),
        _b("b_std_10", "stdlib", 'function main {\n    let m collections.map "a" 1\n    echo (m.len)\n}\n', 0, "单键 Map"),
        _b("b_std_11", "stdlib", 'function main {\n    echo (text.upper 5)\n}\n', 2, "text.upper 收到非 Text → TypeError cli 2"),
        _b("b_std_12", "stdlib", 'function main {\n    let l collections.list 1 2\n    echo (collections.values 5)\n}\n', 2, "values 非 Map"),
    ]

    # 运行时错误
    cases += [
        _b("b_run_01", "runtime", 'function main {\n    throw "boom"\n}\n', 1, "未捕获文本错误"),
        _b("b_run_02", "runtime", 'function main {\n    try {\n        throw "inner"\n    } catch e {\n        echo "msg:" $e.message "code:" $e.code\n    }\n}\n', 0, "catch 错误对象字段"),
        _b("b_run_03", "runtime", 'function classify n:Int returns:Text {\n    match n {\n        case 1 { return "one" }\n        default { return "other" }\n    }\n}\nfunction main {\n    echo (classify 9)\n}\n', 0, "match default 兜底"),
        _b("b_run_04", "runtime", 'class C {\n    field x Int\n}\nfunction main {\n    let c C\n    echo $c.x\n}\n', 1, "无构造器字段未初始化"),
        _b("b_run_05", "runtime", 'function main {\n    let x null\n    echo (x.foo 1)\n}\n', 1, "null 方法调用"),
        _b("b_run_06", "runtime", 'function main {\n    let l collections.list 1 2\n    echo (l.missing 3)\n}\n', 1, "List 未知方法"),
        _b("b_run_07", "runtime", 'function main {\n    let m collections.map "a" 1\n    echo (m.missing)\n}\n', 1, "Map 未知成员"),
        _b("b_run_08", "runtime", 'function main {\n    echo ("abc".missing)\n}\n', 1, "Text 未知方法"),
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
