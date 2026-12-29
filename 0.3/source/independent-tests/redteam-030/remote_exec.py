# -*- coding: utf-8 -*-
"""
在 Kali 远端运行的批量执行助手（python3）。由本地 orchestrator 经 ssh 调用，
返回 JSON 数组：每条含 mynux 与参考 shell(dash) 的 stdout/stderr/exit。
不修改远端生产源码、既有 tests 或构建脚本。
"""
import json
import os
import subprocess
import sys

ROOT = "/home/kali/Mynux-Linux"
MYNUX = ROOT + "/mynux"
DASH = "/usr/bin/dash"
RTP = ROOT + "/independent-tests/redteam-030"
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


def _case_dir(cid):
    d = RTP + "/tmp/" + cid
    os.makedirs(d, exist_ok=True)
    return d


def mode_shell():
    d = RTP + "/cases/shell"
    out = []
    for fn in sorted(os.listdir(d)):
        if not fn.endswith(".mynux"):
            continue
        cid = fn[:-6]
        cdir = _case_dir(cid)
        m = _run([MYNUX, "run", os.path.join(d, fn)], cdir)
        s = _run([DASH, os.path.join(d, fn[:-6] + ".sh")], cdir)
        out.append({"id": cid, "mynux": m, "ref": s})
    return out


def mode_cross():
    d = RTP + "/cases/cross"
    out = []
    for fn in sorted(os.listdir(d)):
        if not fn.endswith(".mynux"):
            continue
        cdir = _case_dir(fn[:-6])
        m = _run([MYNUX, "run", os.path.join(d, fn)], cdir)
        out.append({"id": fn[:-6], "mynux": m})
    return out


def mode_robust():
    d = RTP + "/cases/robust"
    out = []
    for fn in sorted(os.listdir(d)):
        if not fn.endswith(".mynux"):
            continue
        cdir = _case_dir(fn[:-6])
        m = _run([MYNUX, "run", os.path.join(d, fn)], cdir, timeout=20.0)
        out.append({"id": fn[:-6], "mynux": m})
    return out


if __name__ == "__main__":
    mode = sys.argv[1]
    fn = {"shell": mode_shell, "cross": mode_cross, "robust": mode_robust}[mode]
    print(json.dumps(fn(), ensure_ascii=False))
