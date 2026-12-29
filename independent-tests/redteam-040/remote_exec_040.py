# -*- coding: utf-8 -*-
"""Kali 远端批量执行助手（python3）。由本地 orchestrator 经 ssh 调用，返回 JSON。
不修改生产源码、既有 tests、构建脚本或既有报告。
"""
import json
import os
import subprocess
import sys

ROOT = "/home/kali/Mynux-Linux"
MYNUX = ROOT + "/.work/integration-target/release/mynux"
DASH = "/usr/bin/dash"
RTP = ROOT + "/independent-tests/redteam-040"
TIMEOUT = 15.0


def _run(cmd, cwd, timeout=TIMEOUT):
    rec = {"exit": None, "stdout": "", "stderr": "", "timed_out": False, "crashed": False}
    try:
        p = subprocess.run(cmd, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            stdin=subprocess.DEVNULL, timeout=timeout)
        rec["exit"] = p.returncode
        rec["stdout"] = p.stdout.decode("utf-8", "replace").replace("\r\n", "\n").rstrip("\n")
        rec["stderr"] = p.stderr.decode("utf-8", "replace").replace("\r\n", "\n").rstrip("\n")
    except subprocess.TimeoutExpired:
        rec["timed_out"] = True
        try:
            p.kill()
        except Exception:
            pass
        rec["exit"] = -1
    except Exception as e:
        rec["stderr"] = repr(e)
        rec["exit"] = -1
    if rec["exit"] in (139, 136, 134, 132):
        rec["crashed"] = True
    return rec


def mode_lang():
    d = RTP + "/cases/lang"
    mani = json.loads(open(d + "/manifest.json", encoding="utf-8").read())
    out = []
    for c in mani:
        fn = d + "/" + c["id"] + ".mynux"
        rec = {}
        for mode in ("run", "vm", "native"):
            rec[mode] = _run([MYNUX, mode, fn], RTP)
        out.append({"id": c["id"], "expect_exit": c["expect_exit"],
                    "vm_compatible": c["vm_compatible"], "results": rec})
    return out


def mode_shell():
    d = RTP + "/cases/shell"
    mani = json.loads(open(d + "/manifest.json", encoding="utf-8").read())
    out = []
    for c in mani:
        cid = c["id"]
        m = _run([MYNUX, "run", d + "/" + cid + ".mynux"], RTP)
        s = _run([DASH, d + "/" + cid + ".sh"], RTP)
        out.append({"id": cid, "mynux": m, "ref": s})
    return out


if __name__ == "__main__":
    mode = sys.argv[1]
    fn = {"lang": mode_lang, "shell": mode_shell}[mode]
    print(json.dumps(fn(), ensure_ascii=False))
