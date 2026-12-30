#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
WP-ADV 独立对抗 / 边界测试 runner（Mynux 0.5.0-dev，Wave-4）

只服务于独立测试发现者：期望来自契约条款，不抄实现输出。
用法见 README.md；机器可读结果 results.json + 可读 SUMMARY.md。

退出码：
  0 = 全部执行用例 PASS（PENDING/SKIP/NOT_RUN 不计失败）
  1 = 存在 FAIL
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import io
import zipfile
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ADV_DIR = Path(__file__).resolve().parent / "cases" / "adv"

# ---------------------------------------------------------------------------
# 用例数据结构（manifest.py 中登记）
#
# 必填：id, category, argv（列表，占位 {exe}/{file}/{port}/{url}），expect_rc
# 可选：
#   source: 内联源码字符串（写到临时 cwd 下 <id>.mynux）
#   source_file: 相对 cases/adv/ 的源文件路径（复制到临时 cwd）
#   fixtures: [ (src_rel, dst_rel) ]，复制到临时 cwd，src 相对 cases/adv/
#   stdin_payload: bytes|list[bytes]（std-proto 用例）
#   tool: "lsp"|"debug"|"prof" —— 直接定位 exe 同目录工具二进制
#   expect_stdout: {"mode": "exact"|"regex"|"contains"|"any", "value": ...}
#   expect_stderr: {"contains": [...], "forbidden": [...], "empty": false}
#   timeout_sec: 默认 8
#   mock: None 或 {kind, ...} 本地回环 mock 配置
#   pending: True 记 PENDING（不计 PASS/FAIL）；skip_reason
#   contract_ref, rationale
# ---------------------------------------------------------------------------


# ---------------------------------------------------------------------------
# 本地回环 mock HTTP（仅 127.0.0.1，不做扫描/爆破/压测）
# ---------------------------------------------------------------------------

class _MockState:
    def __init__(self, cfg: dict):
        self.cfg = cfg or {}
        self.requests: list[str] = []
        self.lock = threading.Lock()


class MockHandler(BaseHTTPRequestHandler):
    server_version = "mynux-adv-mock/0.1"

    def log_message(self, fmt, *args):  # 静音默认访问日志
        return

    def _record(self, path: str):
        with self.server.state.lock:
            self.server.state.requests.append(path)

    def do_GET(self):
        self._record(self.path)
        cfg = self.server.state.cfg
        kind = cfg.get("kind", "ok")
        if kind == "redirect":
            steps = int(cfg.get("steps", 20))
            m = re.match(r"^/step/(\d+)$", self.path)
            n = int(m.group(1)) if m else 0
            if n < steps:
                self.send_response(302)
                self.send_header("Location", f"/step/{n + 1}")
                self.end_headers()
                return
            self.send_response(404)
            self.end_headers()
            self.wfile.write(b"end")
            return
        if kind == "gzip":
            import gzip
            raw = cfg.get("raw_size", 16 * 1024 * 1024)
            body = gzip.compress(b"A" * raw)
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Encoding", "gzip")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if kind == "slow":
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.end_headers()
            delay = float(cfg.get("delay_sec", 0.2))
            total = int(cfg.get("total", 100))
            for i in range(total):
                self.wfile.write(b"A")
                self.wfile.flush()
                time.sleep(delay)
            return
        if kind == "robots":
            if self.path == "/robots.txt":
                body = b"User-agent: *\nDisallow: /private\n"
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.end_headers()
            self.wfile.write(b"public-body")
            return
        # ok
        body = cfg.get("body", b"hello-mock")
        if isinstance(body, str):
            body = body.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class MockServer:
    def __init__(self, cfg: dict):
        self.state = _MockState(cfg)
        self.state.lock = threading.Lock()
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), MockHandler)
        self.httpd.state = self.state
        self.port = self.httpd.server_address[1]
        self._thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.httpd.shutdown()
        self.httpd.server_close()

    def request_count(self, path_prefix: str) -> int:
        with self.state.lock:
            return sum(1 for p in self.state.requests if p.startswith(path_prefix))


# ---------------------------------------------------------------------------
# 进程执行（超时杀进程树，隔离临时 cwd）
# ---------------------------------------------------------------------------

def _build_env() -> dict:
    env = os.environ.copy()
    if sys.platform == "win32":
        posix = str(ROOT / "bin" / "posix")
        bin_dir = str(ROOT / "bin")
        env["PATH"] = os.pathsep.join([posix, bin_dir, r"C:\Users\Administrator\.cargo\bin", env.get("PATH", "")])
    else:
        env["PATH"] = "/usr/local/bin:/usr/bin:/bin"
        env.pop("LD_LIBRARY_PATH", None)
    return env


def _spawn(argv, cwd: Path, stdin_payload: bytes | None, timeout: float):
    env = _build_env()
    popen_kwargs = dict(
        cwd=str(cwd),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        stdin=subprocess.PIPE if stdin_payload is not None else subprocess.DEVNULL,
    )
    if sys.platform == "win32":
        popen_kwargs["creationflags"] = 0x00000200  # CREATE_NEW_PROCESS_GROUP
    else:
        popen_kwargs["start_new_session"] = True
    proc = subprocess.Popen(argv, **popen_kwargs)
    started = time.monotonic()
    timed_out = False
    try:
        out, err = proc.communicate(input=stdin_payload, timeout=timeout)
        rc = proc.returncode
    except subprocess.TimeoutExpired:
        timed_out = True
        _kill_tree(proc)
        out, err = proc.communicate()
        rc = proc.returncode
    ms = int((time.monotonic() - started) * 1000)
    return rc, out or b"", err or b"", ms, timed_out


def _kill_tree(proc: subprocess.Popen):
    if sys.platform == "win32":
        subprocess.run(
            ["taskkill", "/PID", str(proc.pid), "/T", "/F"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
    else:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def _sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


_TOOL_STEM = {"lsp": "mynux-lsp", "debug": "mynux-dbg", "prof": "mynux-prof"}


def _tool_binary(exe: Path, tool: str) -> Path | None:
    suffix = ".exe" if sys.platform == "win32" else ""
    stem = _TOOL_STEM.get(tool, tool)
    cand = exe.parent / f"{stem}{suffix}"
    return cand if cand.is_file() else None


# ---------------------------------------------------------------------------
# 断言
# ---------------------------------------------------------------------------

def _check_stdout(actual: str, spec: dict | None) -> tuple[bool, str]:
    if not spec:
        return True, ""
    mode = spec.get("mode", "any")
    if mode == "any":
        return True, ""
    val = spec.get("value")
    if mode == "exact":
        ok = actual == val
        return ok, "" if ok else f"stdout 期望精确等于 {val!r}，实际 {actual!r}"
    if mode == "contains":
        ok = val in actual
        return ok, "" if ok else f"stdout 缺少 {val!r}"
    if mode == "regex":
        ok = re.search(val, actual) is not None
        return ok, "" if ok else f"stdout 不匹配正则 {val!r}"
    return False, f"未知 stdout 模式 {mode}"


def _check_stderr(actual: str, spec: dict | None) -> tuple[bool, str]:
    if not spec:
        return True, ""
    for needle in spec.get("contains", []):
        if needle not in actual:
            return False, f"stderr 缺少 {needle!r}"
    for bad in spec.get("forbidden", []):
        if bad in actual:
            return False, f"stderr 出现禁词 {bad!r}"
    if spec.get("empty") and actual.strip():
        return False, f"stderr 应为空，实际 {actual!r}"
    return True, ""


def _truncate(b: bytes, limit: int = 64 * 1024) -> str:
    if len(b) > limit:
        return b[:limit].decode("utf-8", errors="replace") + "\n…[截断 %d 字节]" % len(b)
    return b.decode("utf-8", errors="replace")


# ---------------------------------------------------------------------------
# 用例执行
# ---------------------------------------------------------------------------

def _build_pkg_fixture(work: Path, spec: dict) -> dict:
    """按契约 §10.5 布局在临时目录构造本地注册表 + 空项目 manifest。"""
    reg = work / "registry"
    proj = work / "project"
    for pkg in spec["packages"]:
        name, ver = pkg["name"], pkg["version"]
        files = pkg["files"]
        buf = io.BytesIO()
        file_hashes = []
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
            for f in files:
                body = f["body"].encode("utf-8") if isinstance(f["body"], str) else f["body"]
                z.writestr(f["path"], body)
                file_hashes.append({"path": f["path"], "sha256": hashlib.sha256(body).hexdigest()})
        arch = buf.getvalue()
        sha = hashlib.sha256(arch).hexdigest()
        (reg / "archive").mkdir(parents=True, exist_ok=True)
        (reg / "archive" / f"{name}-{ver}.zip").write_bytes(arch)
        idx = reg / "index" / name
        idx.mkdir(parents=True, exist_ok=True)
        meta = {
            "name": name, "version": ver,
            "dependencies": pkg.get("dependencies", {}),
            "archive": f"{name}-{ver}.zip", "sha256": sha, "files": file_hashes,
        }
        (idx / f"{ver}.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    proj.mkdir(parents=True, exist_ok=True)
    manifest = {
        "name": spec["project_name"], "version": spec["project_version"],
        "dependencies": spec["deps"],
    }
    (proj / "mynux-package.json").write_text(
        json.dumps(manifest, indent=2), encoding="utf-8")
    return {"reg": str(reg), "proj": str(proj)}


def _substitute(tok: str, binds: dict, src_file: Path | None, port: int, url: str) -> str:
    return (tok.replace("{exe}", binds["exe"])
               .replace("{file}", str(src_file) if src_file else "")
               .replace("{port}", str(port))
               .replace("{url}", url)
               .replace("{reg}", binds.get("reg", ""))
               .replace("{proj}", binds.get("proj", "")))


def _run_step(step: dict, work: Path, binds: dict, src_file: Path | None,
              mock_ctx, timeout_default: float) -> dict:
    argv = [_substitute(t, binds, src_file, binds["port"], binds["url"])
            for t in step.get("argv", [])]

    tool = step.get("tool")
    if tool:
        tb = _tool_binary(Path(binds["exe"]), tool)
        if tb is None:
            return {"status": "NOT_RUN", "reason": f"工具二进制 {tool} 未找到", "rc": None,
                    "stdout": "", "stderr": "", "ms": None, "timed_out": False}
        argv = [str(tb)] + ([a for a in argv[1:]] if argv and argv[0].endswith(("mynux", "mynux.exe")) else argv)

    # 可选：在执行前篡改 vendor 文件
    tamper = step.get("tamper")
    if tamper:
        tpath = work / tamper["file"]
        tpath.parent.mkdir(parents=True, exist_ok=True)
        tpath.write_text(tamper["body"], encoding="utf-8")

    stdin_payload = step.get("stdin_raw")
    if stdin_payload is None:
        stdin_payload = step.get("stdin_payload")
        if isinstance(stdin_payload, list):
            stdin_payload = b"".join(stdin_payload)

    timeout = float(step.get("timeout_sec", timeout_default))
    rc, out, err, ms, timed_out = _spawn(argv, work, stdin_payload, timeout)
    rec = {
        "status": "FAIL", "rc": rc, "stdout": _truncate(out), "stderr": _truncate(err),
        "ms": ms, "timed_out": timed_out, "reason": "",
    }
    if timed_out:
        rec["reason"] = f"超时（>{timeout}s）后被杀进程树"
        return rec

    ok = True
    reasons = []
    exp_rc = step["expect_rc"]
    if rc != exp_rc:
        ok = False
        reasons.append(f"rc 期望 {exp_rc}，实际 {rc}")
    so_ok, so_msg = _check_stdout(rec["stdout"], step.get("expect_stdout"))
    if not so_ok:
        ok = False
        reasons.append(so_msg)
    se_ok, se_msg = _check_stderr(rec["stderr"], step.get("expect_stderr"))
    if not se_ok:
        ok = False
        reasons.append(se_msg)
    if mock_ctx is not None and step.get("assert_zero_path"):
        n = mock_ctx.request_count(step["assert_zero_path"])
        if n != 0:
            ok = False
            reasons.append(f"前置拦截未生效：mock 收到 {n} 次 {step['assert_zero_path']}")
    artifact = step.get("assert_no_artifact")
    if artifact and (work / artifact).exists():
        ok = False
        reasons.append(f"不应生成可执行产物，但存在 {artifact}")
    rec["status"] = "PASS" if ok else "FAIL"
    rec["reason"] = "; ".join(reasons)
    return rec


def run_case(case: dict, out_root: Path, exe: Path) -> dict:
    rec = {
        "id": case["id"],
        "category": case["category"],
        "title": case.get("title", ""),
        "status": "FAIL",
        "rc": None,
        "stdout": "",
        "stderr": "",
        "ms": None,
        "timed_out": False,
        "reason": "",
        "steps": [],
        "contract_ref": case.get("contract_ref", ""),
        "rationale": case.get("rationale", ""),
    }

    if case.get("pending"):
        rec["status"] = "PENDING"
        rec["reason"] = case.get("skip_reason", "契约/实现尚未接线，二轮复测")
        return rec
    if case.get("skip"):
        rec["status"] = "SKIP"
        rec["reason"] = case.get("skip_reason", "")
        return rec

    tmp = out_root / "raw" / case["id"]
    tmp.mkdir(parents=True, exist_ok=True)
    work = out_root / "tmp_cases" / case["id"]
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True, exist_ok=True)

    src_file = None
    if case.get("source") is not None:
        src_file = work / f"{case['id']}.mynux"
        src_file.write_text(case["source"], encoding="utf-8")
    elif case.get("source_file"):
        rel = case["source_file"]
        shutil.copy2(ADV_DIR / rel, work / Path(rel).name)
        src_file = work / Path(rel).name
    for src_rel, dst_rel in case.get("fixtures", []):
        dst = work / dst_rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ADV_DIR / src_rel, dst)
    for rel, body in case.get("write_files", {}).items():
        dst = work / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(body, encoding="utf-8")

    binds = {"exe": str(exe), "reg": "", "proj": "", "port": 0, "url": ""}
    if case.get("pkg_fixture"):
        binds.update(_build_pkg_fixture(work, case["pkg_fixture"]))

    mock_ctx = None
    if case.get("mock"):
        mock_ctx = MockServer(case["mock"])
        mock_ctx.__enter__()
        binds["port"] = mock_ctx.port
        binds["url"] = f"http://127.0.0.1:{binds['port']}"

    try:
        steps = case.get("steps")
        if not steps:
            steps = [{
                "argv": case.get("argv"),
                "expect_rc": case["expect_rc"],
                "expect_stdout": case.get("expect_stdout"),
                "expect_stderr": case.get("expect_stderr"),
                "stdin_payload": case.get("stdin_payload"),
                "tool": case.get("tool"),
                "timeout_sec": case.get("timeout_sec"),
                "assert_zero_path": case.get("mock", {}).get("assert_zero_path"),
                "assert_no_artifact": case.get("assert_no_artifact"),
            }]
        timeout_default = float(case.get("timeout_sec", 8))
        step_recs = []
        for step in steps:
            step_recs.append(_run_step(step, work, binds, src_file, mock_ctx, timeout_default))

        rec["steps"] = step_recs
        rec["rc"] = step_recs[-1]["rc"] if step_recs else None
        rec["stdout"] = "\n".join(s["stdout"] for s in step_recs)
        rec["stderr"] = "\n".join(s["stderr"] for s in step_recs)
        rec["ms"] = sum(s["ms"] or 0 for s in step_recs)
        rec["timed_out"] = any(s["timed_out"] for s in step_recs)
        non_pass = [s for s in step_recs if s["status"] not in ("PASS", "NOT_RUN")]
        if any(s["status"] == "NOT_RUN" for s in step_recs) and not non_pass:
            rec["status"] = "NOT_RUN"
            rec["reason"] = "；".join(s["reason"] for s in step_recs)
        elif non_pass:
            rec["status"] = "FAIL"
            rec["reason"] = "；".join(f"[{s['status']}] {s['reason']}" for s in step_recs if s["status"] != "PASS")
        else:
            rec["status"] = "PASS"
    finally:
        if mock_ctx is not None:
            mock_ctx.__exit__(None, None, None)

    (tmp / "stdout.txt").write_text(rec["stdout"], encoding="utf-8")
    (tmp / "stderr.txt").write_text(rec["stderr"], encoding="utf-8")
    (tmp / "meta.json").write_text(json.dumps(
        {k: rec[k] for k in ("id", "rc", "ms", "timed_out", "status", "reason")},
        ensure_ascii=False, indent=2), encoding="utf-8")
    return rec


def main():
    ap = argparse.ArgumentParser(description="WP-ADV independent adversarial runner")
    ap.add_argument("--exe", required=True, help="被测 fresh release mynux 二进制路径")
    ap.add_argument("--out", required=True, help="报告输出目录")
    ap.add_argument("--category", default=None, help="只跑指定类别")
    ap.add_argument("--case", default=None, help="只跑指定用例 id")
    ap.add_argument("--timeout", type=float, default=None, help="默认超时秒数覆盖")
    ap.add_argument("--manifest", default=None, help="manifest 路径（默认 cases/adv/manifest.py）")
    args = ap.parse_args()

    exe = Path(args.exe).resolve()
    if not exe.is_file():
        print(f"FATAL: 被测二进制不存在: {exe}", file=sys.stderr)
        return 2
    out_root = Path(args.out).resolve()
    out_root.mkdir(parents=True, exist_ok=True)

    sys.path.insert(0, str(ADV_DIR))
    import manifest  # noqa: E402
    cases = manifest.CASES

    if args.category:
        cases = [c for c in cases if c["category"] == args.category]
    if args.case:
        cases = [c for c in cases if c["id"] == args.case]

    # 二进制指纹
    ver = subprocess.run([str(exe), "--version"], capture_output=True, env=_build_env())
    version_txt = ver.stdout.decode("utf-8", errors="replace").strip()

    header = {
        "runner": "independent-tests/run_adversarial.py",
        "exe": str(exe),
        "sha256": _sha256(exe),
        "mtime": time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(exe.stat().st_mtime)),
        "version": version_txt,
        "platform": platform.platform(),
        "python": sys.version.split()[0],
        "started": time.strftime("%Y-%m-%d %H:%M:%S"),
        "model": "平台默认（委派接口不支持指定与核验模型）",
    }

    results = []
    for case in cases:
        rec = run_case(case, out_root, exe)
        results.append(rec)
        print(f"[{rec['status']}] {rec['id']} {rec['reason']}", flush=True)

    finished = time.strftime("%Y-%m-%d %H:%M:%S")
    summary = summarize(header, results)
    (out_root / "results.json").write_text(
        json.dumps({"header": header, "finished": finished, "summary": summary, "cases": results},
                   ensure_ascii=False, indent=2), encoding="utf-8")
    (out_root / "SUMMARY.md").write_text(render_markdown(header, summary, results), encoding="utf-8")

    fails = [r for r in results if r["status"] == "FAIL"]
    print(f"\n总计 {len(results)}：PASS {summary['pass']} / FAIL {summary['fail']} / "
          f"PENDING {summary['pending']} / SKIP {summary['skip']} / NOT_RUN {summary['not_run']}")
    return 1 if fails else 0


def summarize(header, results):
    cats = {}
    for r in results:
        c = cats.setdefault(r["category"], {"pass": 0, "fail": 0, "pending": 0, "skip": 0, "not_run": 0})
        c[r["status"].lower()] = c.get(r["status"].lower(), 0) + 1
    return {
        "total": len(results),
        "pass": sum(1 for r in results if r["status"] == "PASS"),
        "fail": sum(1 for r in results if r["status"] == "FAIL"),
        "pending": sum(1 for r in results if r["status"] == "PENDING"),
        "skip": sum(1 for r in results if r["status"] == "SKIP"),
        "not_run": sum(1 for r in results if r["status"] == "NOT_RUN"),
        "by_category": cats,
    }


def render_markdown(header, summary, results) -> str:
    lines = []
    lines.append("# WP-ADV 对抗测试 SUMMARY")
    lines.append("")
    lines.append(f"- 被测二进制：`{header['exe']}`")
    lines.append(f"- SHA256：`{header['sha256']}`")
    lines.append(f"- 构建/修改时间：{header['mtime']}")
    lines.append(f"- 版本：{header['version']}")
    lines.append(f"- 平台：{header['platform']}；Python {header['python']}")
    lines.append(f"- 模型：{header['model']}")
    lines.append(f"- 完成时间：{header['started']}")
    lines.append("")
    lines.append(f"**合计 {summary['total']}：PASS {summary['pass']} / FAIL {summary['fail']} / "
                 f"PENDING {summary['pending']} / SKIP {summary['skip']} / NOT_RUN {summary['not_run']}**")
    lines.append("")
    lines.append("## 分类统计")
    lines.append("")
    lines.append("| 类别 | PASS | FAIL | PENDING | SKIP | NOT_RUN |")
    lines.append("|---|---|---|---|---|---|")
    for cat, c in sorted(summary["by_category"].items()):
        lines.append(f"| {cat} | {c.get('pass',0)} | {c.get('fail',0)} | {c.get('pending',0)} | "
                     f"{c.get('skip',0)} | {c.get('not_run',0)} |")
    fails = [r for r in results if r["status"] == "FAIL"]
    if fails:
        lines.append("")
        lines.append("## FAIL 详情")
        lines.append("")
        for r in fails:
            lines.append(f"### {r['id']} — {r['title']}")
            lines.append(f"- 类别：{r['category']}；rc={r['rc']}；耗时 {r['ms']}ms；超时={r['timed_out']}")
            lines.append(f"- 判定：{r['reason']}")
            lines.append(f"- 契约：{r['contract_ref']}")
            lines.append(f"- stdout：`{r['stdout'][:300]}`")
            lines.append(f"- stderr：`{r['stderr'][:300]}`")
            lines.append("")
    return "\n".join(lines)


if __name__ == "__main__":
    sys.exit(main())
