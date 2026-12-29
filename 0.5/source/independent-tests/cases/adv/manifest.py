# -*- coding: utf-8 -*-
"""
WP-ADV round1 用例清单（期望来自契约条款，不抄实现输出）。

字段说明见 `independent-tests/run_adversarial.py` 与 README.md。
状态口径：PASS / FAIL / PENDING（契约未接线，二轮复测）/ SKIP / NOT_RUN。
模型：平台默认（委派接口不支持指定与核验模型）。
"""

import json
import os
import sys


def _frame(obj: dict) -> bytes:
    body = json.dumps(obj).encode("utf-8")
    return f"Content-Length: {len(body)}\r\n\r\n".encode("utf-8") + body


# 复用源码片段
_ARITH = (
    "function main {\n"
    "    let a 40\n"
    "    let b 2\n"
    "    let s 0\n"
    "    set s a + b\n"
    "    echo \"sum\" $s\n"
    "    return 0\n"
    "}\n"
)

_CRAWL_DEEP_HTML = (
    "import std.crawl\n"
    "function main {\n"
    "    let html \"" + "<html><body>" + "<div>" * 2000 + "x" + "</div>" * 2000 + "</body></html>" + "\"\n"
    "    let h crawl.select $html \"div\"\n"
    "    echo \"nodes-ok\"\n"
    "}\n"
)

CASES = [
    # ------------------------------------------------------------------ P0
    {
        "id": "p0_recursion_depth",
        "category": "p0-regression",
        "title": "递归深度超 512 受控报错，不栈溢出",
        "source": (
            "function f n:Int returns:Int {\n"
            "    if n == 0 {\n        return 0\n    }\n"
            "    return f (n - 1)\n"
            "}\n"
            "function main {\n    echo (f 600)\n    return 0\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["递归/调用深度超过 512"]},
        "timeout_sec": 8,
        "contract_ref": "COMMON_RULES §1 P0 六项；运行时深度守卫 512",
        "rationale": "600 层递归必须受控运行时错误退出，禁止 SIGSEGV/栈溢出。",
    },
    {
        "id": "p0_loop_budget_stmt_body",
        "category": "p0-regression",
        "title": "死循环（带语句体）命中步数预算受控退出",
        "source": (
            "function main {\n"
            "    let i 0\n"
            "    while true {\n"
            "        let x 1\n"
            "        set i i + 1\n"
            "    }\n"
            "    return 0\n"
            "}\n"
        ),
        "argv": ["{exe}", "run", "--max-steps", "100", "{file}"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["执行步数超过上限"]},
        "timeout_sec": 8,
        "contract_ref": "COMMON_RULES §1 P0 死循环步数预算；ISS-P0-04",
        "rationale": "有限步数预算内必须报预算耗尽错误，不得挂死。",
    },
    {
        "id": "p0_loop_empty_body_budget",
        "category": "p0-regression",
        "title": "空体死循环同样受步数预算约束（疑似边界缺陷观察项）",
        "source": (
            "function main {\n"
            "    while true {\n"
            "    }\n"
            "    return 0\n"
            "}\n"
        ),
        "argv": ["{exe}", "run", "--max-steps", "100", "{file}"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["执行步数超过上限"]},
        "timeout_sec": 5,
        "contract_ref": "COMMON_RULES §1 P0 死循环步数预算；卡片 §5 --max-steps 死循环",
        "rationale": "空体 while 循环不执行语句，步进点可能未命中；若超时即记录为疑似预算守卫边界缺陷。",
    },
    {
        "id": "p0_malformed_let",
        "category": "p0-regression",
        "title": "`let x hi` 裸标识符语法错误，不回退运行期命令未找到",
        "source": "let x hi\n",
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "COMMON_RULES §1 P0；frontend-let-bare-ident.mynux",
        "rationale": "残缺 let 必须解析期 rc=2，不得变成运行期 NotFound。",
    },
    {
        "id": "p0_bare_star",
        "category": "p0-regression",
        "title": "表达式位置裸 `*` 不得被静默当作 glob",
        "source": "echo (1+2) * 3\n",
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "COMMON_RULES §1 P0；frontend-bare-star.mynux",
        "rationale": "裸 * 必须 fatal 解析错误。",
    },

    # -------------------------------------------------------------- generics
    {
        "id": "g_positive",
        "category": "generics",
        "title": "擦除式泛型函数正例，Int/Text 实参运行时擦除",
        "source": (
            "function identity<T> x:T returns:T {\n    return x\n}\n"
            "function main {\n"
            "    let n identity<Int>(42)\n    echo $n\n"
            "    let t identity<Text>(\"hello\")\n    echo $t\n"
            "    return 0\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "exact", "value": "42\nhello\n"},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §1.3、§5",
        "rationale": "g57 镜像正例：擦除后两后端输出一致。",
    },
    {
        "id": "g_arity_mismatch",
        "category": "generics",
        "title": "类型实参个数不符 check 拒绝 rc=2",
        "source": (
            "function id<T> x:T returns:T {\n    return x\n}\n"
            "function main {\n    let r id<Int, Float>(1)\n    echo $r\n}\n"
        ),
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["类型实参个数不符"]},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §2 诊断表",
        "rationale": "声明 1 个类型参数、调用给 2 个，静态层应判 arity。",
    },
    {
        "id": "g_unknown_type_param",
        "category": "generics",
        "title": "未知类型标注 check 拒绝 rc=2",
        "source": (
            "function id<T> x:U returns:T {\n    return x\n}\n"
            "function main {\n    let r id<Int>(1)\n    echo $r\n}\n"
        ),
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["未知类型参数"]},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §2 诊断表",
        "rationale": "U 既非类型参数也非内置/已声明类型。",
    },
    {
        "id": "g_inference_conflict",
        "category": "generics",
        "title": "同类型参数字面量类型冲突 check 拒绝 rc=2",
        "source": (
            "function pair<T> a:T b:T {\n    return a\n}\n"
            "function caller {\n    return pair(1, \"x\")\n}\n"
        ),
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["类型参数推断冲突"]},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §2 诊断表",
        "rationale": "同一 T 一处 Int 一处 Text，静态可判定冲突。",
    },
    {
        "id": "g_unclosed_decl",
        "category": "generics",
        "title": "泛型参数列表未闭合 `>` 受控解析错误",
        "source": "function f<T x:T {\n    return x\n}\n",
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §1.1、§2.1",
        "rationale": "未闭合列表按 ParseError 路径 rc=2，不死循环。",
    },
    {
        "id": "g_deep_unclosed_lt",
        "category": "generics",
        "title": "2000 个未闭合 `<` 解析限时受控报错",
        "source": "function f<T" + "<" * 2000 + " x:T {\n    return x\n}\n",
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 3,
        "contract_ref": "卡片 §1 深嵌套泛型标注；COMMON_RULES §1 长链迭代化",
        "rationale": "超长未闭合尖括号必须在 2s 内解析失败，不爆栈/不挂死。",
    },
    {
        "id": "g_compare_mixed",
        "category": "generics",
        "title": "同行多个 `<`/`>` 按比较运算符解析",
        "source": (
            "function main {\n"
            "    let a 1\n    let b 2\n"
            "    echo (a < b and b > a)\n"
            "    return 0\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "exact", "value": "true\n"},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §1.2 歧义消解",
        "rationale": "非可调用前缀的 `<` 回退为比较运算符。",
    },
    {
        "id": "g_no_space_compare",
        "category": "generics",
        "title": "无空格 `a<b` 比较边界（消歧观察项）",
        "source": (
            "function main {\n"
            "    let a 1\n    let b 2\n"
            "    echo (a<b)\n"
            "    return 0\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "exact", "value": "true\n"},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §1.2 歧义消解",
        "rationale": "无空格比较不应被误判为未闭合泛型调用。",
    },

    # -------------------------------------------------------------- inherit
    {
        "id": "inh_missing_parent",
        "category": "inherit",
        "title": "extends 不存在的父类：运行时受控错误 rc=1",
        "source": "class A extends Missing {\n}\nfunction main {\n    return 0\n}\n",
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["尚未定义"]},
        "timeout_sec": 5,
        "contract_ref": "卡片 §2；g61 单文件继承正例",
        "rationale": "父类未定义不得 panic；check 暂不拦截，运行时受控报错。",
    },
    {
        "id": "inh_self_inherit",
        "category": "inherit",
        "title": "自继承 `class A extends A` 循环检测 rc=2",
        "source": "class A extends A {\n}\nfunction main {\n    return 0\n}\n",
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["类继承存在循环"]},
        "timeout_sec": 5,
        "contract_ref": "卡片 §2 直接自继承",
        "rationale": "自继承必须静态循环检测，快速退出。",
    },
    {
        "id": "inh_mutual_inherit",
        "category": "inherit",
        "title": "双类互相继承受控拒绝 rc=2",
        "source": (
            "class A extends B {\n}\n"
            "class B extends A {\n}\n"
            "function main {\n    return 0\n}\n"
        ),
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "卡片 §2 双类互相继承",
        "rationale": "环/顺序违规必须受控报错，不得 SIGSEGV/挂死。",
    },
    {
        "id": "inh_super_no_parent",
        "category": "inherit",
        "title": "无父类使用 super 受控拒绝",
        "source": (
            "class B {\n"
            "    method greet name:Text returns:Text {\n"
            "        return super.greet $name\n"
            "    }\n}\n"
            "function main {\n    let b B\n    echo (b.greet \"x\")\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["super"]},
        "timeout_sec": 5,
        "contract_ref": "卡片 §2；运行时-async-await契约 §3 super 报错单测",
        "rationale": "无父类上下文 super 调用必须受控拒绝，不 panic。",
    },
    {
        "id": "inh_crossfile_positive",
        "category": "inherit",
        "title": "跨文件继承正例（当前解析未闭环，二轮复测）",
        "pending": True,
        "skip_reason": "跨文件 extends 解析在当前运行时返回“父类尚未定义”，待 WP-R3 闭环后复测。",
    },
    {
        "id": "inh_crossfile_super",
        "category": "inherit",
        "title": "跨文件 super 方法调用骨架（WP-R3 排队，未就绪）",
        "pending": True,
        "skip_reason": "父类位于另一模块文件、子类经 extends 继承并 super.方法 调用；跨文件解析未闭环，待 WP-R3。骨架：app/base.mynux 定义 Base.greet；main.mynux `import app.base` 声明 Sub extends Base 调 super.greet，期望 stdout 与单文件 g61 一致。",
    },

    # ---------------------------------------------------------------- borrow
    {
        "id": "br_default_clean",
        "category": "borrow",
        "title": "默认不开 strict-borrow：干净程序 check rc=0",
        "source": (
            "function add a:Int b:Int returns:Int {\n    return a + b\n}\n"
            "function main {\n    let c add 1 2\n    echo $c\n}\n"
        ),
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 0,
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §3.2、§3.3",
        "rationale": "默认关闭借用检查，行为与 0.4.0 兼容。",
    },
    {
        "id": "br_strict_clean",
        "category": "borrow",
        "title": "strict-borrow 下合法程序不误报 rc=0",
        "source": (
            "function add a:Int b:Int returns:Int {\n    return a + b\n}\n"
            "function main {\n    let c add 1 2\n    echo $c\n}\n"
        ),
        "argv": ["{exe}", "check", "--strict-borrow", "{file}"],
        "expect_rc": 0,
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §3.3",
        "rationale": "形参/返回值路径不应触发借用逃逸误报。",
    },
    {
        "id": "br_const_reassign",
        "category": "borrow",
        "title": "常量重赋值 strict 拒绝 rc=2",
        "source": "function main {\n    const a 1\n    set a 2\n    echo $a\n}\n",
        "argv": ["{exe}", "check", "--strict-borrow", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["常量重赋值"]},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §3.1 常量重赋值",
        "rationale": "const 绑定不可变，strict 模式必须诊断。",
    },
    {
        "id": "br_escape",
        "category": "borrow",
        "title": "局部变量返回逃逸 strict 拒绝 rc=2",
        "source": "function f {\n    let x 1\n    return x\n}\nfunction main {\n    echo (f)\n}\n",
        "argv": ["{exe}", "check", "--strict-borrow", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["借用逃逸"]},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §3.1 借用逃逸",
        "rationale": "返回局部变量引用属于逃逸模式。",
    },
    {
        "id": "br_closure_capture_reassign",
        "category": "borrow",
        "title": "闭包捕获后外层重赋值 strict 拒绝 rc=2",
        "source": (
            "function outer {\n"
            "    let n 1\n"
            "    function inner {\n        return n\n    }\n"
            "    set n 2\n}\n"
            "function main {\n    echo (outer)\n}\n"
        ),
        "argv": ["{exe}", "check", "--strict-borrow", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["闭包"]},
        "timeout_sec": 5,
        "contract_ref": "高级语义-泛型与借用检查.md §3.1 闭包捕获重赋值",
        "rationale": "捕获局部在闭包定义后被再次绑定，应诊断。",
    },

    # ----------------------------------------------------------------- async
    {
        "id": "as_two_futures",
        "category": "async",
        "title": "两个 Future 依次 await 取值正例",
        "source": (
            "async function mk v:Text returns:Text {\n    return \"got:\" + v\n}\n"
            "function main {\n"
            "    let a (mk \"one\")\n    let b (mk \"two\")\n"
            "    let x (await a)\n    let y (await b)\n"
            "    echo $x\n    echo $y\n    return 0\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "exact", "value": "got:one\ngot:two\n"},
        "timeout_sec": 8,
        "contract_ref": "运行时-async-await契约.md §3 g60",
        "rationale": "FIFO 调度 + await 取值，两任务结果精确正确。",
    },
    {
        "id": "as_await_non_future",
        "category": "async",
        "title": "await 非 Future 受控类型错误，不 panic",
        "source": "function main {\n    let x (await 42)\n    echo $x\n}\n",
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["await 只能作用于 Future"]},
        "timeout_sec": 5,
        "contract_ref": "运行时-async-await契约.md §2.2、§2.4",
        "rationale": "await Int 必须 TypeError 受控退出，不挂死。",
    },
    {
        "id": "as_cancel",
        "category": "async",
        "title": "语言侧 Future 取消（尚未暴露，二轮复测）",
        "pending": True,
        "skip_reason": "async_cancel 原语已在运行时，但未向 Mynux 代码暴露 future.cancel()；见运行时契约 §4。",
    },
    {
        "id": "as_deadloop_async",
        "category": "async",
        "title": "异步忙等待步数预算（协作式边界观察项，二轮复测）",
        "pending": True,
        "skip_reason": "任务体协作式调度、无函数内挂起点；待续体恢复后按契约复测忙等待预算。",
    },
    {
        "id": "as_cancel_wakes_waiter",
        "category": "async",
        "title": "取消 Future 唤醒等待者并上抛取消（语言表面未暴露，二轮复测）",
        "pending": True,
        "skip_reason": "运行时已有 async_cancel 原语与 async_cancel_wakes_waiter_as_cancelled 单测，但语言侧 future.cancel() 未暴露；待 WP-R4 接入后补：等待者 await 被取消的 Future 应收到取消异常而非静默挂起。",
    },

    # ------------------------------------------------------------------ enum
    {
        "id": "en_bare_variant",
        "category": "enum",
        "title": "裸枚举变体构造与回显正例",
        "source": (
            "enum Color { Red Green Blue }\n"
            "function main {\n    let c Color.Red\n    echo $c\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "Color.Red"},
        "timeout_sec": 5,
        "contract_ref": "g36_enum_echo_variant.mynux",
        "rationale": "无 payload 变体构造/回显稳定。",
    },
    {
        "id": "en_missing_variant_catch",
        "category": "enum",
        "title": "未知变体进入 catch 分支",
        "source": (
            "enum Color { Red Green Blue }\n"
            "function main {\n"
            "    try {\n        echo Color.Missing\n    } catch e {\n        echo \"unknown-variant\"\n    }\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "unknown-variant"},
        "timeout_sec": 5,
        "contract_ref": "g36；g30 枚举错误分支",
        "rationale": "未知变体异常可被 try/catch 捕获。",
    },
    {
        "id": "en_payload_construct",
        "category": "enum",
        "title": "带 payload 枚举构造（构造侧未接线，二轮复测）",
        "pending": True,
        "skip_reason": "Enum.Variant(a,b) 带 payload 构造尚未在 run 后端接线；见运行时契约 §4。",
    },
    {
        "id": "en_payload_match_bind",
        "category": "enum",
        "title": "关联值枚举 match 绑定骨架（WP-R2 在跑，未就绪）",
        "pending": True,
        "skip_reason": "match 侧 payload 绑定已就位，构造侧未接线；骨架期望接线后：Point(3,4) 命中 case Shape.Point(x,y) 输出 `7`，Circle 分支回退不命中。契约：运行时契约 §4；parse_match_pattern/parse_match_bindings。",
        "source": (
            "enum Shape { Point(Int, Int) Circle(Int) }\n"
            "function main {\n"
            "    let p Shape.Point(3, 4)\n"
            "    match p {\n"
            "        case Shape.Point(x, y) {\n"
            "            echo x + y\n"
            "        }\n"
            "        case Shape.Circle(r) {\n"
            "            echo r\n"
            "        }\n"
            "    }\n"
            "    return 0\n"
            "}\n"
        ),
    },

    # -------------------------------------------------------------------- cli
    {
        "id": "cl_maxsteps_zero",
        "category": "cli",
        "title": "--max-steps 0 为非法参数 rc=2",
        "source": _ARITH,
        "argv": ["{exe}", "run", "--max-steps", "0", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "卡片 §5；main.rs parse_max_steps",
        "rationale": "步数预算必须为正整数，0 解析期拒绝。",
    },
    {
        "id": "cl_maxsteps_negative",
        "category": "cli",
        "title": "--max-steps -1 非法参数 rc=2",
        "source": _ARITH,
        "argv": ["{exe}", "run", "--max-steps", "-1", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "卡片 §5；parse_max_steps",
        "rationale": "负数不得解析为 u64。",
    },
    {
        "id": "cl_maxsteps_abc",
        "category": "cli",
        "title": "--max-steps abc 非法参数 rc=2",
        "source": _ARITH,
        "argv": ["{exe}", "run", "--max-steps", "abc", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "卡片 §5；parse_max_steps",
        "rationale": "非数字参数解析期拒绝。",
    },
    {
        "id": "cl_maxsteps_overflow",
        "category": "cli",
        "title": "--max-steps 超 u64 上界 rc=2",
        "source": _ARITH,
        "argv": ["{exe}", "run", "--max-steps", "18446744073709551616", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "卡片 §5；parse_max_steps",
        "rationale": "u64 溢出不得 panic/截断。",
    },
    {
        "id": "cl_unknown_subcommand",
        "category": "cli",
        "title": "未知子命令 rc=2",
        "argv": ["{exe}", "no-such-cmd"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "main.rs 未知子命令分支",
        "rationale": "未知命令受控用法错误退出。",
    },
    {
        "id": "cl_check_syntax",
        "category": "cli",
        "title": "check 解析错误 rc=2",
        "source": "let x hi\n",
        "argv": ["{exe}", "check", "{file}"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "卡片 §5",
        "rationale": "静态检查路径错误退出码契约一致。",
    },
    {
        "id": "cl_native_explain",
        "category": "cli",
        "title": "native 后端纯算术正例（回退允许，输出须与 run 一致）",
        "source": _ARITH,
        "argv": ["{exe}", "native", "--explain", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "sum 42"},
        "timeout_sec": 8,
        "contract_ref": "卡片 §1；阻断修复-native.md；COMMON_RULES §2.3",
        "rationale": "native 未命中可回退 run；stdout 必须与 run 一致，--explain 记录命中/回退。",
    },
    {
        "id": "cl_vm_run",
        "category": "cli",
        "title": "VM 后端纯算术正例输出一致",
        "source": _ARITH,
        "argv": ["{exe}", "vm", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "sum 42"},
        "timeout_sec": 8,
        "contract_ref": "VM 与性能工作包契约.md",
        "rationale": "VM 字节码后端与 tree 解释器输出一致。",
    },

    # -------------------------------------------------------------------- pkg
    {
        "id": "pk_help",
        "category": "pkg",
        "title": "pkg help rc=0",
        "argv": ["{exe}", "pkg", "help"],
        "expect_rc": 0,
        "timeout_sec": 5,
        "contract_ref": "包管理引擎契约 §10.1",
        "rationale": "帮助路径退出码 0。",
    },
    {
        "id": "pk_unknown_subcommand",
        "category": "pkg",
        "title": "pkg 未知子命令 rc=2",
        "argv": ["{exe}", "pkg", "bogus"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "包管理引擎契约 §10.3",
        "rationale": "未知子命令用法错误 rc=2。",
    },
    {
        "id": "pk_add_missing_name",
        "category": "pkg",
        "title": "pkg add 缺包名 rc=2",
        "argv": ["{exe}", "pkg", "add"],
        "expect_rc": 2,
        "timeout_sec": 5,
        "contract_ref": "包管理引擎契约 §10.1、§10.3",
        "rationale": "缺位置参数 rc=2。",
    },
    {
        "id": "pk_list_empty",
        "category": "pkg",
        "title": "空项目 pkg list rc=0",
        "argv": ["{exe}", "pkg", "list"],
        "expect_rc": 0,
        "timeout_sec": 5,
        "contract_ref": "包管理引擎契约 §10.1",
        "rationale": "无锁文件时列出空表，不报错。",
    },
    {
        "id": "pk_verify_empty_project",
        "category": "pkg",
        "title": "空项目 pkg verify rc=1（缺 manifest/锁）",
        "argv": ["{exe}", "pkg", "verify"],
        "expect_rc": 1,
        "timeout_sec": 5,
        "contract_ref": "包管理引擎契约 §10.3",
        "rationale": "无 manifest 无法校验属包管理错误 rc=1。",
    },
    {
        "id": "pk_offline_miss",
        "category": "pkg",
        "title": "离线模式缓存未命中 rc=1",
        "argv": ["{exe}", "pkg", "install", "--offline"],
        "expect_rc": 1,
        "timeout_sec": 5,
        "contract_ref": "包管理引擎契约 §10.2 --offline、§10.3",
        "rationale": "离线未命中必须报错，不得联网。",
    },
    {
        "id": "pk_local_install_verify_tamper",
        "category": "pkg",
        "title": "本地注册表安装/校验/篡改检出闭环",
        "pkg_fixture": {
            "project_name": "demo",
            "project_version": "0.1.0",
            "deps": {"foo": "*"},
            "packages": [{
                "name": "foo", "version": "1.0.0",
                "files": [
                    {"path": "package.json", "body": '{"name":"foo","version":"1.0.0"}'},
                    {"path": "lib/foo.mynux", "body": "function main {\n    echo \"foo-ok\"\n}\n"},
                ],
            }],
        },
        "steps": [
            {"argv": ["{exe}", "pkg", "install", "--registry", "{reg}", "--project", "{proj}", "--offline"],
             "expect_rc": 0},
            {"argv": ["{exe}", "pkg", "list", "--registry", "{reg}", "--project", "{proj}"],
             "expect_rc": 0, "expect_stdout": {"mode": "contains", "value": "foo 1.0.0"}},
            {"argv": ["{exe}", "pkg", "verify", "--registry", "{reg}", "--project", "{proj}"],
             "expect_rc": 0, "expect_stdout": {"mode": "contains", "value": "校验通过"}},
            {"argv": ["{exe}", "pkg", "verify", "--registry", "{reg}", "--project", "{proj}"],
             "expect_rc": 1, "expect_stderr": {"contains": ["哈希不一致"]},
             "tamper": {"file": "project/vendor/foo/1.0.0/lib/foo.mynux", "body": "echo \"tampered\"\n"}},
        ],
        "timeout_sec": 10,
        "contract_ref": "包管理引擎契约 §9.1/§9.3/§10.5",
        "rationale": "安装成功、干净校验通过；篡改 vendor 文件后 verify 必须检出哈希不符并拒绝。",
    },
    {
        "id": "pk_traversal_module_name",
        "category": "pkg",
        "title": "import 名含 `..` 路径穿越被拒绝",
        "source": "import ../escape\nfunction main {\n    echo 1\n}\n",
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 2,
        "expect_stderr": {"contains": ["模块名"]},
        "timeout_sec": 5,
        "contract_ref": "包管理引擎契约 §2 validate_module_segments；manifest.rs",
        "rationale": "父目录分量不得进入模块解析路径。",
    },

    # ------------------------------------------------------------ crawl-local
    {
        "id": "cr_scheme_file",
        "category": "crawl-local",
        "title": "file:// 本地文件协议拒绝，秘密内容不泄露",
        "write_files": {"secret.txt": "SECRET-PANDA-4242"},
        "argv": ["{exe}", "crawl", "fetch", "file:///secret.txt"],
        "expect_rc": 2,
        "expect_stdout": {"mode": "exact", "value": ""},
        "timeout_sec": 5,
        "contract_ref": "爬虫引擎契约 §3.1；COMMON_RULES §6",
        "rationale": "非 http(s) scheme 必须拒绝，绝不回读本地文件。",
    },
    {
        "id": "cr_scheme_ftp",
        "category": "crawl-local",
        "title": "ftp:// 非支持协议受控拒绝",
        "argv": ["{exe}", "crawl", "fetch", "ftp://127.0.0.1/x"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["UnsupportedScheme"]},
        "timeout_sec": 5,
        "contract_ref": "爬虫引擎契约 §3.1；main.rs cmd_crawl_fetch",
        "rationale": "仅 http/https；ftp 传输层不支持须受控报错。",
    },
    {
        "id": "cr_redirect_limit",
        "category": "crawl-local",
        "title": "重定向循环超上限受控报错，不无限跟随",
        "mock": {"kind": "redirect", "steps": 20},
        "argv": ["{exe}", "crawl", "fetch", "{url}/step/0"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["RedirectLimit"]},
        "timeout_sec": 8,
        "contract_ref": "爬虫引擎契约 §3.1；main.rs follow_redirects（上限 5）",
        "rationale": "超过重定向上限必须快速报错，不得循环请求。",
    },
    {
        "id": "cr_gzip_bomb",
        "category": "crawl-local",
        "title": "gzip 解压炸弹受 max_body 上限拦截",
        "mock": {"kind": "gzip", "raw_size": 16 * 1024 * 1024},
        "argv": ["{exe}", "crawl", "fetch", "{url}", "--max-bytes", "256"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["PayloadTooLarge"]},
        "timeout_sec": 8,
        "contract_ref": "爬虫引擎契约 §3.1；卡片 §7 gzip max_body",
        "rationale": "16MB 解压量在 256KB 上限处受控拒绝，不得解压完整包。",
    },
    {
        "id": "cr_robots_prefilter",
        "category": "crawl-local",
        "title": "robots 禁止路径在发请求前拦截，mock 零命中",
        "mock": {"kind": "robots", "assert_zero_path": "/private"},
        "argv": ["{exe}", "crawl", "fetch", "{url}/private", "--respect-robots"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["RobotsBlocked"]},
        "timeout_sec": 8,
        "contract_ref": "爬虫引擎契约 §3.1 robots；卡片 §7",
        "rationale": "拦截必须发生在请求 /private 之前；mock 仅应收到 robots.txt。",
    },
    {
        "id": "cr_deep_nested_html",
        "category": "crawl-local",
        "title": "2000 层嵌套 HTML 选择器解析不爆栈不 panic",
        "source": _CRAWL_DEEP_HTML,
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "nodes-ok"},
        "timeout_sec": 10,
        "contract_ref": "卡片 §7 病态 HTML；爬虫契约 §3.3 选择器",
        "rationale": "超深嵌套标签不得触发 html 解析器栈溢出/SIGSEGV。",
    },
    {
        "id": "cr_slow_drip",
        "category": "crawl-local",
        "title": "慢滴漏响应在超时预算内受控超时",
        "mock": {"kind": "slow", "total": 200, "delay_sec": 0.2},
        "argv": ["{exe}", "crawl", "fetch", "{url}"],
        "expect_rc": 1,
        "timeout_sec": 15,
        "contract_ref": "爬虫引擎契约 §3.1 超时；卡片 §7 慢滴漏",
        "rationale": "滴漏不得把客户端无限拖住；默认 10s 超时预算内受控退出。",
    },

    # ------------------------------------------------------------ tools-proto
    {
        "id": "tp_lsp_glued_frames",
        "category": "tools-proto",
        "title": "LSP initialize+shutdown+exit 粘包正常退出 rc=0",
        "tool": "lsp",
        "stdin_payload": [
            _frame({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": None}}),
            _frame({"jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": {}}),
            _frame({"jsonrpc": "2.0", "method": "exit", "params": {}}),
        ],
        "argv": ["{exe}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "serverInfo"},
        "expect_stderr": {"empty": True},
        "timeout_sec": 5,
        "contract_ref": "调试器与LSP契约.md §2、§3.1",
        "rationale": "分帧粘包不丢响应；退出通知后进程干净退出。",
    },
    {
        "id": "tp_lsp_bad_content_length",
        "category": "tools-proto",
        "title": "Content-Length 与体不符后 EOF 优雅退出",
        "tool": "lsp",
        "stdin_raw": b"Content-Length: 50\r\n\r\n",
        "argv": ["{exe}"],
        "expect_rc": 0,
        "timeout_sec": 3,
        "contract_ref": "调试器与LSP契约.md §2 read_frame UnexpectedEof",
        "rationale": "EOF 不应挂死或 panic；按非致命 EOF 退出。",
    },
    {
        "id": "tp_lsp_oversized_header",
        "category": "tools-proto",
        "title": "超大 Content-Length 头部不 OOM 不崩溃",
        "tool": "lsp",
        "stdin_raw": b"Content-Length: 999999999\r\n\r\n",
        "argv": ["{exe}"],
        "expect_rc": 0,
        "timeout_sec": 3,
        "contract_ref": "调试器与LSP契约.md §2；卡片 §8",
        "rationale": "超大声明长度不得导致内存暴涨/崩溃，EOF 后受控退出。",
    },
    {
        "id": "tp_dap_unknown_command",
        "category": "tools-proto",
        "title": "DAP 未知命令返回 success=false，不挂死",
        "tool": "debug",
        "stdin_payload": [
            _frame({"seq": 1, "type": "request", "command": "initialize", "arguments": {}}),
            _frame({"seq": 2, "type": "request", "command": "no_such_command", "arguments": {}}),
            _frame({"seq": 3, "type": "request", "command": "disconnect", "arguments": {}}),
        ],
        "argv": ["{exe}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": '"success":false'},
        "timeout_sec": 5,
        "contract_ref": "调试器与LSP契约.md §4.2",
        "rationale": "未知命令应回错误响应而非崩溃/挂死。",
    },
    {
        "id": "tp_prof_run",
        "category": "tools-proto",
        "title": "Profiler 子集程序出文本报告（Functions/add/Hotspots 段齐全）",
        "tool": "prof",
        "source": (
            "function add a:Int b:Int {\n"
            "    return a + b\n"
            "}\n"
            "function main {\n"
            "    let x 3\n"
            "    let y add x 4\n"
            "    let z add y 1\n"
            "    echo \"z:\" $z\n"
            "}\n"
        ),
        "argv": ["{exe}", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "Functions"},
        "timeout_sec": 8,
        "contract_ref": "调试器与LSP契约.md §5.3；profiler_e2e.rs",
        "rationale": "mini_rt 子集程序经 profiler 出报告；文本段须含 Functions 与热点段，函数名 add/main 可见。",
    },
    {
        "id": "tp_dap_stacktrace",
        "category": "tools-proto",
        "title": "DAP 会话 stackTrace 帧序列骨架（WP-TOOLS 阶段2 复测）",
        "pending": True,
        "skip_reason": "骨架：initialize → launch(source) → setBreakpoints → continue 停住后 stackTrace，期望 body.stackFrames 顶层在前、含 add/main 帧。当前 ADV 仅已跑通 initialize/未知命令；完整会话链路待 WP-TOOLS 阶段2 稳定后补实跑。契约：调试器与LSP契约 §4.2 stackTrace/scopes/variables/evaluate。",
    },
    {
        "id": "tp_lsp_diagnostics",
        "category": "tools-proto",
        "title": "LSP publishDiagnostics 真实 parser 诊断骨架（WP-TOOLS 阶段2 复测）",
        "pending": True,
        "skip_reason": "骨架：initialize(rootUri=临时目录) → textDocument/didOpen 一个解析错误文件 → 期望服务端回 publishDiagnostics，位置/severity 映射 parser 诊断。待 WP-TOOLS 阶段2 接线后补实跑。契约：调试器与LSP契约 §3.2 诊断映射、§3.3 符号表/hover。",
    },

    # ------------------------------------------------------------------- aot
    {
        "id": "at_reject_container_program",
        "category": "aot",
        "title": "AOT 超子集（容器/内置）程序构建期拒绝，不留可执行产物",
        "tool": "mynux-aot",
        "source": (
            "import std.collections\n"
            "function main {\n"
            "    let fs collections.list \"a\" \"b\"\n"
            "    echo $fs\n    return 0\n}\n"
        ),
        "argv": ["{exe}", "{file}", "-o", "at_out.exe"],
        "expect_rc": 1,
        "assert_no_artifact": "at_out.exe",
        "timeout_sec": 10,
        "contract_ref": "AOT-v0.1-契约与限制.md §1.2、§2.2",
        "rationale": "子集外程序构建期 Unsupported 拒绝，不壳内回退、不生成可运行制品。",
    },
    {
        "id": "at_reject_type_error",
        "category": "aot",
        "title": "AOT 类型错误程序运行时 TypeError rc=2（未调用函数类型不匹配不误拒）",
        "tool": "mynux-aot",
        "source": (
            "function f n:Int returns:Int {\n"
            "    return n\n"
            "}\n"
            "function main {\n"
            "    let y (f \"x\")\n"
            "    echo $y\n"
            "    return 0\n"
            "}\n"
        ),
        "steps": [
            {
                "tool": "mynux-aot",
                "argv": ["{exe}", "{file}", "-o", "at_type.exe"],
                "expect_rc": 0,
            },
            {
                "argv": [
                    sys.executable,
                    "-c",
                    (
                        "import os, subprocess, sys; "
                        "exe = os.path.join(os.getcwd(), 'at_type.exe'); "
                        "r = subprocess.run([exe], capture_output=True); "
                        "err = r.stderr.decode('utf-8', 'replace'); "
                        "print('rc=%d err=%r' % (r.returncode, err)); "
                        "ok = r.returncode == 2 and err.startswith('TypeError:') and r.returncode not in (-11, -6, 139, 134); "
                        "sys.exit(0 if ok else 1)"
                    ),
                ],
                "expect_rc": 0,
                "expect_stdout": {"mode": "contains", "value": "rc=2"},
                "expect_stderr": {"empty": True},
            },
        ],
        "timeout_sec": 10,
        "contract_ref": "AOT-v0.1-契约与限制.md §1.2；T3 VM parity（类型守卫在调用点机器码路径触发）",
        "rationale": "参数类型不匹配在运行期经 TYPE_ERROR 桥触发受控 TypeError（stderr TypeError: 前缀，rc=2，无崩溃/101），构建期成功生成独立制品。",
    },
    {
        "id": "at_valid_program_link_pending",
        "category": "aot",
        "title": "AOT 合法 Int/Bool 程序编译为独立可执行制品并实跑通过",
        "pending": False,
        "tool": "mynux-aot",
        "source": (
            "function sum2 a:Int b:Int returns:Int {\n"
            "    return a + b\n"
            "}\n"
            "function main {\n"
            "    echo \"sum:\" (sum2 40 2)\n"
            "    return 0\n"
            "}\n"
        ),
        "steps": [
            {
                "tool": "mynux-aot",
                "argv": ["{exe}", "{file}", "-o", "at_valid.exe"],
                "expect_rc": 0,
            },
            {
                "argv": [
                    sys.executable,
                    "-c",
                    (
                        "import os, subprocess, sys; "
                        "exe = os.path.join(os.getcwd(), 'at_valid.exe'); "
                        "r = subprocess.run([exe], capture_output=True); "
                        "out = r.stdout.decode('utf-8', 'replace'); "
                        "print('rc=%d out=%r' % (r.returncode, out)); "
                        "ok = r.returncode == 0 and out == 'sum: 42\\n' and r.stderr == b''; "
                        "sys.exit(0 if ok else 1)"
                    ),
                ],
                "expect_rc": 0,
                "expect_stdout": {"mode": "contains", "value": "rc=0 out='sum: 42\\n'"},
                "expect_stderr": {"empty": True},
            },
        ],
        "timeout_sec": 10,
        "contract_ref": "AOT-v0.1-契约与限制.md §2、§3",
        "rationale": "mynux-aot 为合法 Int/Bool 子集生成独立 PE32+/ELF64 制品（内嵌 9 桥接 stub，无解释器回退），实跑 rc=0 且 stdout 精确匹配。",
    },
]


# 0.5.0 closure: replace legacy wave-4 PENDING entries whose contracts are now implemented.
from pathlib import Path as _Path
import sys as _sys
if str(_Path(__file__).resolve().parent) not in _sys.path:
    _sys.path.insert(0, str(_Path(__file__).resolve().parent))
from pending_cases import CASES as _CLOSED_PENDING_CASES  # noqa: E402

_closed_by_id = {c['id']: c for c in _CLOSED_PENDING_CASES}
CASES = [_closed_by_id.get(c['id'], c) for c in CASES]
