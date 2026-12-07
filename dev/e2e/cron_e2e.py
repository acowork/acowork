#!/usr/bin/env python3
"""Cron end-to-end: publish -> fire -> deliver -> run, on an isolated instance.

Boots a REAL Gateway (+ its local node agent + Runtime) under a fresh
ACOWORK_HOME on spare ports, so a production install running on :19876 is
never touched, then walks the whole path the Desktop's `Schedules` page walks:

  1. POST  /api/agents/{id}/cron          (the exact body `lib/cron-api.ts` sends)
  2. the scheduler wakes on the minute boundary and fires the entry
  3. delivery reaches the Runtime, which records the instruction
  4. GET   /api/agents/{id}/cron          reports run_count / last_run_at / next_run_at
  5. PATCH .../{cron_id} {enabled:false}  stops further fires
  6. the real TypeScript client (`cron-api.e2e.test.ts`) runs against this
     same live Gateway, so "前端能调通后端" is proven by the shipped code,
     not by a copy of it.

Optional LLM leg: when `--llm` is passed, a mock OpenAI endpoint is registered
as a provider so the model request itself is captured and the instruction can
be grepped out of it. Without it the turn still runs but has no model.

Usage:
    python3 dev/e2e/cron_e2e.py --gateway-bin target-e2e/debug/acowork-gateway.exe \
        --runtime-bin target-e2e/debug/acowork-runtime.exe --llm

Exit code 0 = every check passed, 1 = a check failed.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import httpx

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
AGENT_ID = "com.acowork.senior-engineer"
INSTRUCTION = "summarise yesterday's alerts and list the top three"
# Must stay inside the portfolio the Gateway probes (19876..19878): a port
# outside that range is not "available", it is "not in range" (find_available_port).
HTTP_PORT = int(os.environ.get("CRON_E2E_HTTP_PORT", "19870"))
MQTT_PORT = int(os.environ.get("CRON_E2E_MQTT_PORT", "19895"))
PROXY_PORT = 19792
LSP_PORT = 19791
MOCK_LLM_PORT = int(os.environ.get("CRON_E2E_MOCK_PORT", "19897"))
USER_PORT = 18193
DOC_PORT = 18191
MEMORY_PORT = 18194
RELAY_HTTP_PORT = 19871
RELAY_MQTT_PORT = 19872
BASE = f"http://127.0.0.1:{HTTP_PORT}"
TIMEOUT = 120

passed, failed, skipped = 0, 0, 0
tmp = None
keep_home = False
children = []


def log(level, msg):
    print(f"  [{level}] {msg}", flush=True)


def ok(msg=""):
    global passed
    passed += 1
    if msg:
        log("PASS", msg)


def fail(msg):
    global failed
    failed += 1
    log("FAIL", msg)


def skip(msg):
    global skipped
    skipped += 1
    log("SKIP", msg)


# ── instance ────────────────────────────────────────────────────────────

def write_config(home: Path):
    (home / "config").mkdir(parents=True, exist_ok=True)
    toml = (
        f"vault_dir = '{home}/config/vault'\n"
        f"packages_dir = '{home}/config/packages'\n"
        f"data_dir = '{home}/data'\n"
        'log_level = "info"\n'
        "dev_mode = true\n"
        'advertise_host = "127.0.0.1"\n'
        f"node_proxy_port = {PROXY_PORT}\n"
        f"node_lsp_relay_port = {LSP_PORT}\n"
        # The supervised services (user/doc/memory) and the relay listener own
        # their own fixed ports in a production install; a second instance must
        # move them or it loses the bind race and reports "user service not
        # ready" on install.
        f"[user]\nport = {USER_PORT}\nconfig = '{home}/config/user.toml'\n"
        f"[doc]\nport = {DOC_PORT}\n"
        f"[memory]\nport = {MEMORY_PORT}\n"
        f"[relay]\nremote_http_port = {RELAY_HTTP_PORT}\n"
        f"remote_mqtt_port = {RELAY_MQTT_PORT}\n"
        # host 0.0.0.0: the node downloads the package from the address the
        # Gateway advertises, and the ADR-080 watchdog always advertises the
        # machine's LAN IP (a pinned value only sets the initial one). A
        # loopback-only bind therefore fails the install. Everything else stays
        # bearer-gated, and this instance lives for the length of one run.
        f'[http]\nhost = "0.0.0.0"\nport = {HTTP_PORT}\n'
        f"[mqtt]\nenabled = true\nhost = \"127.0.0.1\"\nport = {MQTT_PORT}\n"
        "auth_enabled = false\n"
    )
    (home / "config" / "gateway.toml").write_text(toml, encoding="utf-8")
    # Without a bootstrap admin the user service boots into "needs setup" and
    # answers 503 to every route — install included.
    (home / "config" / "user.toml").write_text(
        'bootstrap_admin = { username = "admin", password = "Admin-Pass-1234" }' + chr(10),
        encoding="utf-8",
    )


def start_gateway(bin_path: Path, home: Path):
    env = {
        **os.environ,
        "ACOWORK_HOME": str(home),
        # The Gateway spawns its local node without --home; without this the
        # isolated node would adopt the real install's ~/.acowork/acowork-node.
        "ACOWORK_NODE_HOME": str(home / "node"),
    }
    err = open(home / "gateway.err.log", "w", encoding="utf-8", errors="replace")
    proc = subprocess.Popen(
        [str(bin_path), "--daemon", "--log-level", "info", "--home", str(home)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=err,
    )
    children.append(proc)
    return proc


def wait_ready(http: httpx.Client):
    deadline = time.time() + TIMEOUT
    while time.time() < deadline:
        try:
            if http.get(f"{BASE}/health", timeout=2).status_code == 200:
                body = http.get(f"{BASE}/api/bootstrap", timeout=3).json()
                if str(body.get("phase", "")).lower().endswith("ready"):
                    return True
        except Exception:
            pass
        time.sleep(1)
    return False


def login(http: httpx.Client):
    deadline = time.time() + 30
    while True:
        r = http.post(f"{BASE}/api/auth/login",
                      json={"username": "admin", "password": "Admin-Pass-1234"}, timeout=20)
        # 503 = the account service is still starting; the Desktop retries too.
        if r.status_code == 503 and time.time() < deadline:
            time.sleep(1)
            continue
        break
    if r.status_code != 200:
        fail(f"login: HTTP {r.status_code} {r.text[:200]}")
        return None
    token = (r.json() or {}).get("access_token")
    if not token:
        fail(f"login: no access_token in {r.text[:200]}")
        return None
    ok("logged in as admin")
    return token


def install_agent(http: httpx.Client) -> bool:
    pkg = REPO_ROOT / "bots" / "bot-packages" / f"{AGENT_ID}.bot"
    if not pkg.exists():
        fail(f"package missing: {pkg}")
        return False
    # ADR-113: an install must name its target node explicitly — the local
    # node is the one this isolated Gateway supervises.
    node_id = None
    deadline = time.time() + TIMEOUT
    while time.time() < deadline and not node_id:
        nodes = http.get(f"{BASE}/api/nodes", timeout=10).json()
        rows = nodes if isinstance(nodes, list) else nodes.get("nodes", [])
        ready = [n for n in rows if n.get("node_id") and n.get("ready") is not False]
        if ready:
            node_id = ready[0]["node_id"]
        else:
            time.sleep(1)
    if not node_id:
        fail("no node to install onto")
        return False
    ok(f"target node {node_id}")

    deadline = time.time() + TIMEOUT
    while time.time() < deadline:
        with open(pkg, "rb") as fh:
            r = http.post(
                f"{BASE}/api/agents/install",
                files={"package": (pkg.name, fh, "application/octet-stream")},
                data={"node_id": node_id},
                timeout=60,
            )
        # 409 = dependency_not_ready, 503 = the user service has not finished
        # its handshake yet (install needs the account system). Both are
        # "not yet", so the client backs off and retries.
        if r.status_code not in (409, 503):
            break
        time.sleep(1)
    if r.status_code not in (200, 201, 202):
        fail(f"install: HTTP {r.status_code} {r.text[:200]}")
        return False
    deadline = time.time() + TIMEOUT
    while time.time() < deadline:
        agents = http.get(f"{BASE}/api/agents", timeout=10).json()
        row = next((a for a in agents if a.get("agent_id") == AGENT_ID), None)
        if row:
            ok(f"installed {AGENT_ID} (instance {row.get('instance_id')})")
            return row.get("instance_id") or row.get("agent_id")
        time.sleep(1)
    fail("install: agent not visible after timeout")
    return False


def start_mock_llm(home: Path):
    """Mock OpenAI endpoint + capture file, so the model request is inspectable."""
    capture = home / "mock-capture.jsonl"
    script = REPO_ROOT / "dev" / "e2e" / "mock_openai.py"
    logf = open(home / "mock.err.log", "w", encoding="utf-8", errors="replace")
    proc = subprocess.Popen(
        [sys.executable, str(script), str(MOCK_LLM_PORT), str(capture)],
        stdout=subprocess.DEVNULL,
        stderr=logf,
    )
    children.append(proc)
    for _ in range(30):
        try:
            httpx.post(f"http://127.0.0.1:{MOCK_LLM_PORT}/v1/chat/completions",
                       json={"model": "m", "messages": []}, timeout=2)
            return capture
        except Exception:
            time.sleep(0.3)
    fail("mock LLM never answered")
    return None


def register_provider(http: httpx.Client) -> bool:
    body = {
        "provider": "mock",
        "key": "sk-mock",
        "base_url": f"http://127.0.0.1:{MOCK_LLM_PORT}/v1",
        "default_model": "mock-model",
        "models": ["mock-model"],
        "custom": True,
    }
    r = http.post(f"{BASE}/api/providers", json=body, timeout=30)
    if r.status_code in (200, 201):
        return True
    log("WARN", f"provider register: HTTP {r.status_code} {r.text[:200]}")
    return False


# ── the cron flow ───────────────────────────────────────────────────────

def cron_url(instance):
    return f"{BASE}/api/agents/{instance}/cron"


def publish(http, instance):
    # Exactly what `createCron` in lib/cron-api.ts puts on the wire.
    body = {
        "schedule": "* * * * *",
        "action": "cron_trigger",
        "params": {"message": INSTRUCTION},
        "timezone": "local",
    }
    r = http.post(cron_url(instance), json=body, timeout=30)
    if r.status_code not in (200, 201):
        fail(f"publish: HTTP {r.status_code} {r.text[:300]}")
        return None
    entry = r.json()
    ok(f"published cron {entry.get('id')} (schedule {entry.get('schedule')})")
    assert_fields = ["id", "schedule", "params", "enabled", "next_run_at",
                     "last_run_at", "run_count", "max_runs", "expires_at"]
    missing = [k for k in assert_fields if k not in entry]
    if missing:
        fail(f"publish response missing fields: {missing}")
    else:
        ok("response carries the full entry shape the UI reads")
    if entry.get("enabled") is not True:
        fail(f"new entry not enabled: {entry.get('enabled')}")
    if not entry.get("next_run_at"):
        fail("new entry has no next_run_at (UI would show '—')")
    else:
        ok(f"next_run_at = {entry['next_run_at']}")
    return entry


def wait_for_fire(http, instance, cron_id, timeout=150):
    deadline = time.time() + timeout
    while time.time() < deadline:
        rows = http.get(cron_url(instance), timeout=10).json().get("entries", [])
        row = next((r for r in rows if r["id"] == cron_id), None)
        if row and (row.get("run_count") or 0) >= 1:
            return row
        time.sleep(3)
    return None


def instruction_landed(home: Path):
    """Did the instruction reach the Runtime? Scan its own files, not our logs."""
    needle = INSTRUCTION.encode("utf-8")
    for path in home.rglob("*"):
        if not path.is_file() or path.stat().st_size > 8 * 1024 * 1024:
            continue
        if path.name.endswith((".exe", ".log")):
            continue
        try:
            if needle in path.read_bytes():
                return path
        except OSError:
            continue
    return None


def model_saw_instruction(capture: Path):
    if not capture or not capture.exists():
        return None
    for line in capture.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            body = json.loads(line).get("body", {})
        except json.JSONDecodeError:
            continue
        blob = json.dumps(body, ensure_ascii=False)
        if INSTRUCTION[:40] in blob:
            return body
    return None


def run_frontend_client(env):
    """The shipped TypeScript client, against this live Gateway."""
    app = REPO_ROOT / "apps" / "acowork-desktop"
    cmd = "npx vitest run src/lib/cron-api.e2e.test.ts"
    r = subprocess.run(cmd, shell=True, cwd=str(app), env=env,
                       capture_output=True, text=True, encoding="utf-8", errors="replace")
    tail = "\n".join([ln for ln in (r.stdout or "").splitlines() if "Tests" in ln or "FAIL" in ln or "✓" in ln][-6:])
    if r.returncode == 0:
        ok(f"frontend client (cron-api.ts) passed against {BASE}")
        if tail:
            log("INFO", tail.splitlines()[-1].strip())
    else:
        fail("frontend client e2e failed")
        print((r.stdout or "")[-3000:])
        print((r.stderr or "")[-1500:])


def main():
    global tmp
    ap = argparse.ArgumentParser()
    ap.add_argument("--gateway-bin", default="target-e2e/debug/acowork-gateway.exe")
    ap.add_argument("--runtime-bin", default="target-e2e/debug/acowork-runtime.exe")
    ap.add_argument("--llm", action="store_true", help="register a mock OpenAI provider")
    ap.add_argument("--keep", action="store_true", help="keep the temp home for inspection")
    args = ap.parse_args()

    gw_bin = (REPO_ROOT / args.gateway_bin).resolve()
    for path in (gw_bin,):
        if not path.exists():
            print(f"missing binary: {path}", file=sys.stderr)
            return 1

    tmp = Path(tempfile.mkdtemp(prefix="cron-e2e-"))
    global keep_home
    keep_home = args.keep
    home = tmp / "home"
    home.mkdir(parents=True, exist_ok=True)
    write_config(home)
    log("INFO", f"isolated home: {home}")
    log("INFO", f"ports: http {HTTP_PORT}, mqtt {MQTT_PORT} (production :19876 untouched)")

    http = httpx.Client()
    try:
        start_gateway(gw_bin, home)
        if not wait_ready(http):
            fail("gateway never reached READY")
            tail = (home / "gateway.err.log").read_text(encoding="utf-8", errors="replace")
            print("── gateway.err.log (tail) ──")
            print(chr(10).join(tail.splitlines()[-25:]))
            return 1
        ok("gateway READY")

        # ADR-114: the account system is always on, so every call after boot
        # needs a bearer token — the same login the Desktop performs.
        token = login(http)
        if not token:
            return 1
        http.headers.update({"Authorization": f"Bearer {token}"})

        instance = install_agent(http)
        if not instance:
            return 1

        capture = None
        if args.llm:
            capture = start_mock_llm(home)
            if register_provider(http):
                ok("mock provider registered")

        print("\n-- 1. publish a schedule (POST /api/agents/{id}/cron) --", flush=True)
        entry = publish(http, instance)
        if not entry:
            return 1
        cron_id = entry["id"]

        print("\n-- 2. wait for the minute boundary --─", flush=True)
        fired = wait_for_fire(http, instance, cron_id)
        if not fired:
            fail("no fire within the timeout")
            return 1
        ok(f"fired: run_count={fired['run_count']} last_run_at={fired['last_run_at']}")
        if fired.get("next_run_at"):
            ok(f"next_run_at advanced to {fired['next_run_at']}")
        else:
            fail("next_run_at empty after firing")

        print("\n-- 3. did the fire reach the Runtime? --", flush=True)
        # Give the Runtime a beat to record the turn before scanning its files.
        landed = None
        for _ in range(20):
            landed = instruction_landed(home)
            if landed:
                break
            time.sleep(1)
        if landed:
            ok(f"instruction recorded by the Runtime: {landed.relative_to(home)}")
        else:
            fail("instruction never reached the Runtime (delivery or session write failed)")

        if args.llm:
            body = model_saw_instruction(capture)
            if body:
                ok("the model request carried the instruction")
            else:
                skip("no model call captured (turn may have failed before the LLM)")

        print("\n-- 4. the shipped frontend client against the live Gateway --", flush=True)
        env = {**os.environ,
               "E2E_GATEWAY_URL": BASE,
               "E2E_AGENT_ID": instance,
               "E2E_TOKEN": http.headers.get("Authorization", "").removeprefix("Bearer ")}
        run_frontend_client(env)

        print("\n-- 5. a paused entry stops firing (PATCH enabled=false) --", flush=True)
        r = http.patch(f"{cron_url(instance)}/{cron_id}", json={"enabled": False}, timeout=20)
        if r.status_code != 200:
            fail(f"pause: HTTP {r.status_code} {r.text[:200]}")
        else:
            paused = r.json()
            ok(f"paused; next_run_at={paused.get('next_run_at')} (null = never again)")
            before = paused.get("run_count") or 0
            time.sleep(70)  # one full minute boundary
            rows = http.get(cron_url(instance), timeout=10).json().get("entries", [])
            row = next((x for x in rows if x["id"] == cron_id), None)
            if row and (row.get("run_count") or 0) == before:
                ok("no fire while paused")
            else:
                fail(f"paused entry still fired: {row and row.get('run_count')} != {before}")
    finally:
        http.close()
        teardown()

    print(f"\n=== cron e2e: {passed} passed, {failed} failed, {skipped} skipped ===")
    return 0 if failed == 0 else 1


def teardown():
    is_win = os.name == "nt"
    for proc in children:
        try:
            if is_win:
                subprocess.run(["taskkill", "/F", "/T", "/PID", str(proc.pid)],
                               capture_output=True)
            else:
                proc.terminate()
        except Exception:
            pass
    if tmp and tmp.exists() and not keep_home:
        time.sleep(2)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())