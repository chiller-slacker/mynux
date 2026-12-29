# -*- coding: utf-8 -*-
"""
类③生成器：跨平台可移植用例（Windows mynux vs Kali mynux，同一批程序）。
从有效语言程序中挑选不依赖外部命令/文件系统/模块的可移植子集，复制到 cases/cross。
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "lib"))
from common import CASES  # noqa: E402
from gen_lang import build_valid  # noqa: E402

# 每个家族选取数量（合计 ≥ 60）
PER_FAMILY = {
    "arith": 8, "recursion": 5, "closure": 5, "list": 7, "map": 6,
    "text": 6, "loop": 5, "class": 6, "enum": 5, "trycatch": 5,
    "struct": 5, "unicode": 4, "json-runonly": 4,
}


def write_cases():
    valid = build_valid()
    by_family = {}
    for c in valid:
        by_family.setdefault(c["family"], []).append(c)

    out = []
    idx = 0
    for family, count in PER_FAMILY.items():
        for src in by_family.get(family, [])[:count]:
            idx += 1
            out.append({
                "id": f"cross_{idx:03d}",
                "family": family,
                "origin": src["id"],
                "source": src["source"],
                "tags": ["cross", family],
            })

    d = CASES / "cross"
    d.mkdir(parents=True, exist_ok=True)
    for c in out:
        (d / f"{c['id']}.mynux").write_text(c["source"], encoding="utf-8", newline="\n")
    manifest = [{k: v for k, v in c.items() if k != "source"} for c in out]
    (d / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return out


if __name__ == "__main__":
    cs = write_cases()
    print(f"cross={len(cs)}")
