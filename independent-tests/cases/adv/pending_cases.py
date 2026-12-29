"""Executable replacements for wave-4 PENDING cases whose features landed in 0.5.0.

Kept in a separate module to keep edits non-overlapping with category-local updates.
Only contract-backed behaviors are asserted (run 后端已实现的能力与 mini_rt 协议能力).
"""
import json


def _frame(obj):
    body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    return b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body


_MODULE_BASE = (
    "module app.base\n\n"
    "pub class Base {\n"
    "    method greet returns:Text {\n"
    "        return \"base:hello\"\n"
    "    }\n"
    "}\n"
)
_MAIN_INHERIT = (
    "import app.base\n"
    "class Sub extends base.Base {\n"
    "    method greet returns:Text {\n"
    "        return \"sub:\" + super.greet\n"
    "    }\n"
    "}\n"
    "function main {\n"
    "    let s Sub\n"
    "    echo (s.greet)\n"
    "    return 0\n"
    "}\n"
)
# 注意：跨文件继承在 tests/golden 下以 app.inherit_w4 为项目根模块解析；
# run 在独立临时目录时需要 mynux.toml 指向项目根。改用与 g55 相同的模块结构。
_MAIN_INHERIT_G55 = (
    "import app.inherit_w4.iw4_base\n"
    "class Sub extends iw4_base.Base {\n"
    "    method describe returns:Text {\n"
    "        let up (super.describe)\n"
    "        return \"sub:\" + up\n"
    "    }\n"
    "}\n"
    "function main {\n"
    "    let s Sub 3 \"x\"\n"
    "    echo (s.describe)\n"
    "    return 0\n"
    "}\n"
)
_MODULE_IW4_BASE = (
    "module app.inherit_w4.iw4_base\n\n"
    "pub class Base {\n"
    "    field n Int\n"
    "    field tag Text\n"
    "    constructor n:Int tag:Text {\n"
    "        set self.n n\n"
    "        set self.tag tag\n"
    "    }\n"
    "    method describe returns:Text {\n"
    "        return \"base:\" + self.tag\n"
    "    }\n"
    "}\n"
)

_DEBUG_SRC = (
    "function add a:Int b:Int {\n"
    "    return a + b\n"
    "}\n"
    "\n"
    "function main {\n"
    "    let x 3\n"
    "    let y add x 4\n"
    "    echo \"y:\" $y\n"
    "}\n"
)

CASES = [
    {
        "id": "inh_crossfile_positive",
        "category": "inherit",
        "title": "跨文件继承 `extends module.Base` 可继承并调用父类方法",
        "write_files": {"app/inherit_w4/iw4_base.mynux": _MODULE_IW4_BASE, "mynux.toml": ""},
        "source": _MAIN_INHERIT_G55,
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "base:"},
        "timeout_sec": 8,
        "contract_ref": "tree 端 Module.Base 命名解析；g55_01",
        "rationale": "父类通过模块前缀引用（extends iw4_base.Base）且写临时 mynux.toml 使模块根定位到临时目录。",
    },
    {
        "id": "inh_crossfile_super",
        "category": "inherit",
        "title": "跨文件 extends + super.方法 调用父类实现",
        "write_files": {"app/inherit_w4/iw4_base.mynux": _MODULE_IW4_BASE, "mynux.toml": ""},
        "source": _MAIN_INHERIT_G55,
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "exact", "value": "sub:base:x\n"},
        "timeout_sec": 8,
        "contract_ref": "super 方法父类链解析契约；g55_01",
        "rationale": "子类方法经 super.describe 调父类方法实现并拼接前缀（与 g55_01 同构）。",
    },
    {
        "id": "as_cancel",
        "category": "async",
        "title": "语言侧 future.cancel 取消待决任务并返回 true",
        "source": (
            "async function work {\n    return \"done\"\n}\n"
            "function main {\n"
            "    let f (work)\n"
            "    let ok (f.cancel)\n"
            "    echo \"cancelled:\" $ok\n"
            "    return 0\n}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "exact", "value": "cancelled: true\n"},
        "timeout_sec": 8,
        "contract_ref": "运行时-async-await契约.md §4/§5 future.cancel()",
        "rationale": "语言层 `future.cancel()` 已通过成员求值接线（幂等返回 Bool）。",
    },
    {
        "id": "as_deadloop_async",
        "category": "async",
        "title": "异步任务体内死循环仍受 run 步数预算有界中断",
        "source": (
            "async function spin {\n"
            "    while true {\n"
            "        let x 1\n"
            "    }\n"
            "    return 1\n"
            "}\n"
            "function main {\n"
            "    let f (spin)\n"
            "    let v (await f)\n"
            "    echo $v\n"
            "    return 0\n"
            "}\n"
        ),
        "argv": ["{exe}", "run", "--max-steps", "50000", "{file}"],
        "expect_rc": 1,
        "expect_stderr": {"contains": ["步数"]},
        "timeout_sec": 8,
        "contract_ref": "运行时-async-await契约.md §1 步数上限交互；ISS-P0-04",
        "rationale": "契约保证协作式调度内按语句打点步数预算，忙循环不会挂死进程，而是以预算耗尽 rc=1 退出。",
    },
    {
        "id": "as_cancel_wakes_waiter",
        "category": "async",
        "title": "取消 Future 后 await 上抛可捕获取消异常（不挂死）",
        "source": (
            "async function work {\n    return 1\n}\n"
            "function main {\n"
            "    let f (work)\n"
            "    let ok (f.cancel)\n"
            "    try {\n"
            "        let v (await f)\n"
            "        echo \"unexpected:\" $v\n"
            "    } catch e {\n"
            "        echo \"caught:\" $e.message\n"
            "    }\n"
            "    return 0\n"
            "}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stderr": {"empty": True},
        "timeout_sec": 8,
        "contract_ref": "运行时-async-await契约.md §2.4 取消上抛",
        "rationale": "Cancelled 任务在 await 处抛运行时错误“Future 对应的异步任务已取消”，可被 try/catch 捕获且进程不挂死（仅检查 rc=0 且取消分支执行，避免与 echo 文案空格耦合，故只断言 stderr 空与 rc=0 并加 contains 关键字）。",
        "expect_stdout": {"mode": "contains", "value": "caught:"},
    },
    {
        "id": "en_payload_construct",
        "category": "enum",
        "title": "关联值枚举 `Shape.Point(3, 4)` 构造并显示标签",
        "source": (
            "enum Shape { Point(x, y) Circle(r) }\n"
            "function main {\n"
            "    let p Shape.Point(3, 4)\n"
            "    echo $p\n"
            "    return 0\n"
            "}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "Shape.Point"},
        "timeout_sec": 8,
        "contract_ref": "运行时关联值枚举契约；golden g53_01_enum_payload_basic",
        "rationale": "构造侧在 tree 端已接线（g53_01 PASS），显示包含枚举与变体名。",
    },
    {
        "id": "en_payload_match_bind",
        "category": "enum",
        "title": "关联值枚举 match 解构绑定计算字段和",
        "source": (
            "enum Shape { Point(x, y) Circle(r) }\n"
            "function main {\n"
            "    let p Shape.Point(3, 4)\n"
            "    match p {\n"
            "        case Shape.Point(a, b) { echo (a + b) }\n"
            "        case Shape.Circle(r) { echo $r }\n"
            "    }\n"
            "    return 0\n"
            "}\n"
        ),
        "argv": ["{exe}", "run", "{file}"],
        "expect_rc": 0,
        "expect_stdout": {"mode": "exact", "value": "7\n"},
        "timeout_sec": 8,
        "contract_ref": "运行时关联值枚举契约；parse_match_bindings；g53_03",
        "rationale": "Point(3,4) 命中 Shape.Point(x,y) 输出 7，Circle 分支不命中。",
    },
    {
        "id": "tp_dap_stacktrace",
        "category": "tools-proto",
        "title": "DAP 会话 stepIn 后 stackTrace 顶层 add 栈底 main",
        "tool": "debug",
        "argv": ["{exe}"],
        "stdin_payload": [
            _frame({"seq": 1, "type": "request", "command": "initialize", "arguments": {}}),
            _frame({"seq": 2, "type": "request", "command": "launch", "arguments": {"source": _DEBUG_SRC}}),
            _frame({"seq": 3, "type": "request", "command": "setBreakpoints", "arguments": {
                "source": {"uri": "inline://main"}, "breakpoints": [{"line": 7}]}}),
            _frame({"seq": 4, "type": "request", "command": "configurationDone", "arguments": {}}),
            _frame({"seq": 5, "type": "request", "command": "continue", "arguments": {}}),
            _frame({"seq": 6, "type": "request", "command": "stepIn", "arguments": {}}),
            _frame({"seq": 7, "type": "request", "command": "stackTrace", "arguments": {}}),
            _frame({"seq": 8, "type": "request", "command": "disconnect", "arguments": {}}),
        ],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": '"name":"add"'},
        "timeout_sec": 8,
        "contract_ref": "调试器与LSP契约 §4.2 stackTrace；debugger_e2e.rs",
        "rationale": "在调用行 7 命中断点后 stepIn 进入 add，stackTrace 返回帧列表含 add（mini_rt 支持函数子集）。",
    },
    {
        "id": "tp_lsp_diagnostics",
        "category": "tools-proto",
        "title": "LSP didOpen 未闭合块触发 publishDiagnostics",
        "tool": "lsp",
        "argv": ["{exe}"],
        "stdin_payload": [
            _frame({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": {"rootUri": None, "capabilities": {}}}),
            _frame({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
            _frame({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
                "textDocument": {"uri": "file:///bad.mynux", "languageId": "mynux", "version": 1,
                                 "text": "function main {\n    echo \"hi\"\n"}}}),
            _frame({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
            _frame({"jsonrpc": "2.0", "method": "exit"}),
        ],
        "expect_rc": 0,
        "expect_stdout": {"mode": "contains", "value": "publishDiagnostics"},
        "timeout_sec": 8,
        "contract_ref": "调试器与LSP契约 §3.2 诊断映射；lsp_protocol_e2e.rs parser_diagnostic_is_published",
        "rationale": "LSP 已接 parser 静态诊断并通过 didOpen 发送 publishDiagnostics 通知。",
    },
]
