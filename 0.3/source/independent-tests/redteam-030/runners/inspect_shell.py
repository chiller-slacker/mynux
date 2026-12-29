# -*- coding: utf-8 -*-
import json
from pathlib import Path
R = Path(r"C:\Users\Administrator\Desktop\Mynux\independent-tests\redteam-030\results")
d = json.loads((R / "shell.json").read_text(encoding="utf-8"))
for x in d["results"]:
    if x["local"]["verdict"] == "FAIL" or x["remote"]["verdict"] == "FAIL":
        print("=== ", x["id"], x["category"], "|", x["note"])
        print("  local:", x["local"]["verdict"], x["local"]["diff"])
        print("   m out:", repr(x["local"]["mynux_stdout"][:120]))
        print("   r out:", repr(x["local"]["ref_stdout"][:120]))
        print("   m err:", repr(x["local"]["myn_stderr"][:120]))
        print("  remote:", x["remote"]["verdict"], x["remote"]["diff"])
        print("   m out:", repr(x["remote"]["mynux_stdout"][:120]))
        print("   r out:", repr(x["remote"]["ref_stdout"][:120]))
