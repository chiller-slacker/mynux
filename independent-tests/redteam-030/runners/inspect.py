# -*- coding: utf-8 -*-
import json
from pathlib import Path
R = Path(r"C:\Users\Administrator\Desktop\Mynux\independent-tests\redteam-030\results")

for name in ("lang", "shell", "cross", "robust"):
    d = json.loads((R / f"{name}.json").read_text(encoding="utf-8"))
    res = d["results"]
    print(f"\n===== {name} =====")
    for x in res:
        if x.get("verdict") == "FAIL":
            print("FAIL", x["id"], x.get("group") or x.get("category"), x.get("diff"))
            if name == "lang":
                print("  run exit", x["run_exit"], "vm exit", x["vm_exit"])
                print("  run out:", repr(x["run_stdout"][:140]))
                print("  vm  out:", repr(x["vm_stdout"][:140]))
                print("  vm err:", repr(x["vm_stderr"][:140]))
                print("  file:", x["source_file"])
