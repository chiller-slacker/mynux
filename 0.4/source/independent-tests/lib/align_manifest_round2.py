# -*- coding: utf-8 -*-
"""把首轮分叉用例的期望对齐到新 release 的 0.3 契约（仅改 independent-tests 自有 manifest/生成器注释）。"""
import json
from pathlib import Path

BASE = Path(__file__).resolve().parent.parent
MANIFEST = BASE / "cases" / "lang" / "boundary" / "manifest.json"

# id -> (expect_exit, divergence, spec_divergence, note)
UPDATES = {
    "b_enum_03": (1, False, False, "未知枚举变体应报运行时错误退出 1；run/VM 一致"),
    "b_std_04": (2, False, False, "text.trim 收到 Int：双端 TypeError 退出 2"),
    "b_coll_09": (0, False, False, "List 负下标：双端回退 null，退出 0，行为一致"),
    "b_coll_12": (0, False, False, "Map 非 Text 键：双端回退 null，退出 0，行为一致"),
    "b_bind_01": (0, False, False, "读取未定义变量：双端按空/Null，退出 0，行为一致"),
    "b_bind_07": (1, False, False, "同块重复声明：双端运行时错误退出 1，行为一致"),
    "b_bind_08": (1, False, False, "形参与局部同名：双端重复声明错误退出 1，行为一致"),
}

data = json.loads(MANIFEST.read_text(encoding="utf-8"))
for c in data:
    if c["id"] in UPDATES:
        exp, div, spec, note = UPDATES[c["id"]]
        c["expect_exit"] = exp
        c["divergence"] = div
        c["spec_divergence"] = spec
        c["note"] = note

MANIFEST.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print("manifest updated:", list(UPDATES))
