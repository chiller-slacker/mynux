# -*- coding: utf-8 -*-
import json
from pathlib import Path
R = Path(r"C:\Users\Administrator\Desktop\Mynux\independent-tests\redteam-030\results")

ORIG_SHELL = ["sh_kw_07", "sh_q_02", "sh_var_04", "sh_var_05", "sh_var_06",
              "sh_env_03", "sh_nf_03"]
ORIG_LANG = ["b_coll_09", "b_coll_12", "b_bind_01", "b_bind_07", "b_bind_11",
             "b_std_04", "b_std_11"]

sh = json.loads((R / "retest-shell.json").read_text(encoding="utf-8"))["results"]
lang = json.loads((R / "retest-lang.json").read_text(encoding="utf-8"))["results"]

print("=== 原 7 shell 复测 ===")
for x in sh:
    if x["id"] in ORIG_SHELL:
        print(x["id"], "local:", x["local"]["verdict"], x["local"]["diff"],
              "| remote:", x["remote"]["verdict"], x["remote"]["diff"])

print("\n=== 原 7 lang 复测 ===")
for x in lang:
    if x["id"] in ORIG_LANG:
        print(x["id"], x["verdict"], "run=", x["run_exit"], "vm=", x["vm_exit"], x["diff"])

print("\n=== lang 全部 FAIL/SKIP ===")
for x in lang:
    if x["verdict"] != "PASS":
        print(x["id"], x["verdict"], x["group"], x["diff"], x["skip_reason"])

print("\n=== shell 非 PASS ===")
for x in sh:
    if x["local"]["verdict"] != "PASS" or x["remote"]["verdict"] != "PASS":
        print(x["id"], x["local"]["verdict"], x["remote"]["verdict"], x["note"])
