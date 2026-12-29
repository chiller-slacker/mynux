# -*- coding: utf-8 -*-
"""
生成 native 性能版复测新增攻击用例（cases/perf/native/）+ manifest.json。
仅写 independent-tests 自有测试清单，不触碰生产代码。

category:
  pure      —— 预期落在 native 可编译纯 Int/Bool/Text 子集；三后端应一致
  fallback  —— 含容器/闭包/异常/未类型化/Text 形参/内建；native 应回退 tree，
               回退后 stdout/退出码必须与 run 一致，不得改 token/argv
  i64       —— 整数边界 / 除零 / 取模
"""
import json
from pathlib import Path

from common import INDEP

OUT = INDEP / "cases" / "perf" / "native"

CASES = {
    # ---- pure：native 可编译子集 ----
    "pn_arith": {
        "category": "pure",
        "note": "类型化 Int 形参/返回，算术与函数调用",
        "src": """function mul a:Int b:Int returns:Int {
    return a * b + a - b
}

function main {
    echo "r:" (mul 6 7)
}
""",
    },
    "pn_cmp": {
        "category": "pure",
        "note": "Bool 返回，比较运算",
        "src": """function lt a:Int b:Int returns:Bool {
    return a < b
}

function main {
    echo (lt 3 8)
    echo (lt 9 2)
}
""",
    },
    "pn_loop": {
        "category": "pure",
        "note": "while 累加，无 break/continue",
        "src": """function accum n:Int returns:Int {
    let i 1
    let acc 0
    while i <= n {
        set acc acc + i
        set i i + 1
    }
    return acc
}

function main {
    echo "s:" (accum 10)
}
""",
    },
    "pn_nested": {
        "category": "pure",
        "note": "嵌套 while + 内层分支计数",
        "src": """function main {
    let i 1
    let acc 0
    while i <= 3 {
        let j 1
        while j <= 3 {
            set acc acc + i * j
            set j j + 1
        }
        set i i + 1
    }
    echo "acc:" $acc
}
""",
    },
    "pn_text": {
        "category": "pure",
        "note": "Text 字面量与 Int 混排 echo",
        "src": """function main {
    let name "world"
    echo "hello:" $name
    echo "n:" 42
}
""",
    },
    "pn_bool": {
        "category": "pure",
        "note": "Bool 局部与 and/or/not",
        "src": """function main {
    let a true
    let b false
    echo (a and b)
    echo (not b)
}
""",
    },
    "pn_recursion": {
        "category": "pure",
        "note": "类型化递归 factorial",
        "src": """function fact n:Int returns:Int {
    if n <= 1 {
        return 1
    }
    return n * (fact (n - 1))
}

function main {
    echo "fact7:" (fact 7)
}
""",
    },
    "pn_cmp_chain": {
        "category": "pure",
        "note": "多路 CmpBranch：等于/不等/大于/小于/大于等于/小于等于",
        "src": """function classify a:Int b:Int returns:Int {
    if a == b {
        return 1
    }
    if a != b {
        if a > b {
            return 2
        }
        if a < b {
            return 3
        }
    }
    return 0
}

function main {
    echo (classify 4 4)
    echo (classify 9 3)
    echo (classify 2 8)
}
""",
    },
    # ---- fallback：native 必须回退且与 run 一致 ----
    "pf_list": {
        "category": "fallback",
        "note": "List 容器：native 拒绝并回退 tree",
        "src": """function main {
    let xs collections.list 1 2 3
    echo "len:" (xs.len)
}
""",
    },
    "pf_map": {
        "category": "fallback",
        "note": "Map 容器：native 拒绝并回退 tree",
        "src": """function main {
    let m collections.map "a" 1
    echo (m.get "a")
}
""",
    },
    "pf_closure": {
        "category": "fallback",
        "vm_compatible": False,
        "note": "返回闭包/嵌套函数：native 拒绝并回退 tree；VM 子集同样不支持闭包",
        "src": """function mk base:Int {
    function inner n:Int returns:Int {
        return base + n
    }
    return inner
}

function main {
    let f mk 5
    echo (f 3)
}
""",
    },
    "pf_try": {
        "category": "fallback",
        "note": "throw / try-catch 异常：native 拒绝并回退 tree",
        "src": """function risky n:Int returns:Int {
    if n < 0 {
        throw "neg"
    }
    return n * 2
}

function main {
    try {
        echo (risky -1)
    } catch e {
        echo "caught"
    }
}
""",
    },
    "pf_untyped": {
        "category": "fallback",
        "note": "未类型化形参：native 保守拒绝并回退 tree",
        "src": """function f n {
    return n + 1
}

function main {
    echo (f 5)
}
""",
    },
    "pf_text_param": {
        "category": "fallback",
        "note": "Text 形参：native 形参仅 Int/Bool，回退 tree",
        "src": """function greet name:Text returns:Text {
    return name
}

function main {
    echo (greet "hi")
}
""",
    },
    "pf_builtin": {
        "category": "fallback",
        "note": "Text 内建方法 trim：native 子集不含 BuiltinCall，回退 tree",
        "src": """function main {
    let s "  abc  "
    echo (s.trim)
}
""",
    },
    "pf_div_zero": {
        "category": "fallback",
        "note": "除零经 try-catch：含处理器 op，native 回退 tree",
        "src": """function main {
    try {
        let x 10 / 0
        echo $x
    } catch e {
        echo "div0"
    }
}
""",
    },
    # ---- i64 边界（纯整数，预期可 native；回退也须一致）----
    "pi_wrap_max": {
        "category": "i64",
        "note": "INT64_MAX + 1 回绕",
        "src": """function main {
    let max 9223372036854775807
    echo "wrap:" (max + 1)
}
""",
    },
    "pi_wrap_min": {
        "category": "i64",
        "note": "INT64_MIN 取负仍为 MIN（两补码）",
        "src": """function main {
    let min (0 - 9223372036854775807 - 1)
    echo "neg:" (-min)
}
""",
    },
    "pi_min_div_neg1": {
        "category": "i64",
        "note": "MIN / -1 陷阱：被守卫拦下，交回解释器",
        "src": """function main {
    let min (0 - 9223372036854775807 - 1)
    echo "div:" (min / -1) "mod:" (min % -1)
}
""",
    },
    "pi_mul_overflow": {
        "category": "i64",
        "note": "1000000 * 1000000 回绕",
        "src": """function main {
    let a 1000000
    let b 1000000
    echo (a * b)
}
""",
    },
    "pi_signed_div": {
        "category": "i64",
        "note": "有符号整除/取模正负号",
        "src": """function main {
    echo (7 / 2) (7 % 2) (-7 / 2) (-7 % 2)
}
""",
    },
}


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    manifest = []
    for cid, meta in CASES.items():
        (OUT / f"{cid}.mynux").write_text(meta["src"], encoding="utf-8")
        manifest.append({
            "id": cid,
            "category": meta["category"],
            "note": meta["note"],
            "vm_compatible": meta.get("vm_compatible", True),
        })
    (OUT / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    print("perf cases:", len(manifest))


if __name__ == "__main__":
    main()
