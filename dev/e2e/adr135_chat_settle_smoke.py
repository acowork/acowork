#!/usr/bin/env python3
"""ADR-135 Wave 4 — thin chat-settle smoke against a live Gateway + Runtime.

Proves the human-visible settle chain unit tests cannot see end-to-end:
  1. POST a private chat user_message (known message_id)
  2. Wait ≤ N seconds for an agent_message with in_reply_to = that id
  3. Optionally assert Runtime exe path profile matches the build under test

Does NOT start/stop Gateway or Runtime (AGENTS.md). Expects them already up.

Env:
  ACOWORK_GATEWAY_BASE   default http://127.0.0.1:19876
  ACOWORK_NODE_TOKEN     Gateway/node auth token (required for chat-append)
  ACOWORK_CHAT_SESSION   existing private/group chat session id
  ACOWORK_AGENT_INSTANCE agent instance id that owns the chat host
  ACOWORK_TO_USER        human participant id (default: the session peer)
  ACOWORK_SETTLE_SECS    wait budget (default 45)
  ACOWORK_RUNTIME_EXE    optional path; when set, print mtime + preferred_provider gate

Exit 0 = settle observed; non-zero = timeout / HTTP failure / missing env.
"""

from __future__ import annotations

import json
import os
import sys
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path


def env(name: str, default: str | None = None) -> str:
    v = os.environ.get(name, default)
    if v is None or v.strip() == "":
        raise SystemExit(f"missing required env {name}")
    return v.strip()


def http_json(method: str, url: str, body: dict | None, token: str) -> dict:
    data = None if body is None else json.dumps(body).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=data,
        method=method,
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {token}",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            raw = resp.read().decode("utf-8")
            return json.loads(raw) if raw else {}
    except urllib.error.HTTPError as e:
        detail = e.read().decode("utf-8", errors="replace")
        raise SystemExit(f"HTTP {e.code} {url}: {detail}") from e


def runtime_evidence(exe: str) -> None:
    p = Path(exe)
    if not p.is_file():
        raise SystemExit(f"ACOWORK_RUNTIME_EXE not a file: {exe}")
    data = p.read_bytes()
    has = b"preferred_provider" in data
    print(f"runtime exe={p.resolve()} mtime={p.stat().st_mtime} preferred_provider={has}")
    if not has:
        raise SystemExit("runtime binary missing preferred_provider — wrong profile?")


def selftest() -> int:
    """Offline contract checks (no Gateway)."""
    human = str(uuid.uuid4())
    answer = str(uuid.uuid4())
    assert human != answer
    row = {"kind": "agent_message", "meta": {"message_id": answer, "in_reply_to": human}}
    assert row["meta"]["in_reply_to"] == human
    assert row["meta"]["message_id"] != human
    print("PASS selftest: settle id contract")
    return 0


def main() -> int:
    if "--selftest" in sys.argv or os.environ.get("ACOWORK_SMOKE_SELFTEST") == "1":
        return selftest()

    base = os.environ.get("ACOWORK_GATEWAY_BASE", "http://127.0.0.1:19876").rstrip("/")
    token = env("ACOWORK_NODE_TOKEN")
    chat_session = env("ACOWORK_CHAT_SESSION")
    agent = env("ACOWORK_AGENT_INSTANCE")
    to_user = os.environ.get("ACOWORK_TO_USER", "").strip() or "human"
    budget = float(os.environ.get("ACOWORK_SETTLE_SECS", "45"))
    exe = os.environ.get("ACOWORK_RUNTIME_EXE", "").strip()
    if exe:
        runtime_evidence(exe)

    human_id = str(uuid.uuid4())
    append_url = f"{base}/api/intents/chat-append"
    # Human row — Runtime chat host must answer with a fresh id + in_reply_to.
    http_json(
        "POST",
        append_url,
        {
            "chat_session_id": chat_session,
            "kind": "user_message",
            "from": to_user,
            "to": agent,
            "body": "ADR-135 settle smoke ping",
            "meta": {"message_id": human_id},
        },
        token,
    )
    print(f"posted human message_id={human_id}")

    # Poll session messages until an agent_message cites this human row.
    list_url = f"{base}/api/chat-sessions/{chat_session}/messages?limit=50"
    deadline = time.time() + budget
    while time.time() < deadline:
        page = http_json("GET", list_url, None, token)
        rows = page.get("messages") or page.get("items") or page.get("rows") or []
        for row in rows:
            kind = row.get("kind") or ""
            meta = row.get("meta") or {}
            if kind in ("agent_message", "bot_message") and meta.get("in_reply_to") == human_id:
                mid = meta.get("message_id")
                if mid and mid != human_id:
                    print(f"PASS settle answer_id={mid} in_reply_to={human_id}")
                    return 0
                print(f"FAIL answer reused human id: {row}")
                return 2
        time.sleep(1.0)

    print(f"FAIL: no agent_message with in_reply_to={human_id} within {budget}s")
    return 1


if __name__ == "__main__":
    sys.exit(main())
