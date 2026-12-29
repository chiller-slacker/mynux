import json, os, collections

BASE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RES = os.path.join(BASE, "results")

def load(name):
    with open(os.path.join(RES, name), encoding="utf-8") as f:
        return json.load(f)["results"]

lang = load("lang_run_vm.json")
shell = load("shell_diff.json")
cross = load("cross_platform.json")
rob = load("robust.json")

lc = collections.Counter(r["verdict"] for r in lang)
print("lang", dict(lc), "total", len(lang))

def shell_verdict(side):
    c = collections.Counter(r[side]["verdict"] for r in shell)
    return dict(c)
print("shell win", shell_verdict("win"), "kali", shell_verdict("kali"), "total", len(shell))

cc = collections.Counter(r["verdict"] for r in cross)
print("cross", dict(cc), "total", len(cross))

rw = collections.Counter(r["win_verdict"] for r in rob)
rk = collections.Counter(r["kali_verdict"] for r in rob)
print("robust win", dict(rw), "kali", dict(rk), "total", len(rob))

# findings repro existence
repros = [
    r"cases\lang\boundary\b_rec_02.mynux",
    r"cases\robust\rob_rec_300.mynux",
    r"cases\lang\boundary\b_enum_03.mynux",
    r"cases\lang\boundary\b_bind_01.mynux",
    r"cases\lang\boundary\b_std_04.mynux",
    r"cases\lang\boundary\b_coll_09.mynux",
    r"cases\lang\boundary\b_coll_12.mynux",
    r"cases\lang\boundary\b_bind_08.mynux",
    r"cases\lang\boundary\b_bind_07.mynux",
]
print("\nrepro existence:")
for rel in repros:
    p = os.path.join(BASE, rel)
    print(("OK  " if os.path.exists(p) else "MISS"), rel)

# list FAIL details
print("\nFAIL records:")
for r in lang:
    if r["verdict"] == "FAIL":
        print(" LANG", r["id"], r["source_file"], "run", r["run_exit"], "vm", r["vm_exit"])
for r in cross:
    if r["verdict"] == "FAIL":
        print(" CROSS", r["id"], r["source_file"], "win", r["win_exit"], "kali", r["kali_exit"])
for r in rob:
    if r["kali_verdict"] == "FAIL":
        print(" ROB-KALI", r["id"], r["source_file"], r["kali_reason"])
    if r["win_verdict"] == "FAIL":
        print(" ROB-WIN", r["id"], r["source_file"], r["win_reason"])

# crash / timeout sanity
crash = [r["id"] for r in lang if r.get("crashed") or r.get("timed_out")]
print("\nlang crash/timeout:", crash)
crash = [r["id"] for r in rob if r.get("win_crashed") or r.get("kali_crashed") or r.get("win_timed_out") or r.get("kali_timed_out")]
print("rob crash/timeout:", crash)
