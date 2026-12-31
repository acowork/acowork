"""Deterministic wire-layer LLM mock (OpenAI Chat Completions + Anthropic Messages).

Purpose: be the LLM an Agent Runtime talks to, so the whole wire contract —
SSE parsing, `tool_calls` reassembly, the Anthropic Messages variant, the
Gateway's provider probe, retry/fault paths — can be driven end to end with
no real model and no network. It is the stub for the *provider* seam
(`base_url`), which is the only seam that reaches the standalone Python
smokes: the trait-level stubs in Rust cannot.

Run:  python dev/e2e/mock_openai.py [port] [capture-file] [scenario-file]

Every POST is appended to the capture file as one JSON line
`{"ts", "path", "body"}` — the request body a test asserts on. The capture
file defaults into the OS temp dir, not the CWD: this script is run from the
repo root, and a stray `mock-capture.jsonl` there is noise in `git status`.

Routes (matched by suffix, so any base_url prefix works):
  POST .../chat/completions    OpenAI Chat Completions (JSON, or SSE when
                               `stream: true`)
  POST .../messages            Anthropic Messages (JSON, or SSE when
                               `stream: true`)
  GET  .../models              OpenAI-compatible model list

Scripted turns (optional; JSON, either in $MOCK_OPENAI_SCENARIO or the third
argv): a list of turns, or `{"turns": [...]}`. Turns are consumed in order,
one per request. An optional `"when"` filter ({stream, tools}) leaves a
non-matching turn queued for the request that does match. Per turn:

  {"text": "hello"}                                   # text reply
  {"tool_calls": [{"name": "todo_write",              # tool call reply
                   "arguments": {...}}]}              # dict or JSON string
  {"fault": {"kind": "rate_limit", "retry_after": 1}} # 429 + Retry-After
  {"fault": {"kind": "slow", "delay": 2.0}}           # delay before first byte
  {"fault": {"kind": "drop", "after": 1}}             # cut the stream mid-way
  {"stop": "length"}                                  # override finish/stop
  {"when": {"stream": true, "tools": true, "path": "messages"}}  # match guard

When the script is exhausted (or no scenario was given) every call gets the
same canned text reply — which is what the attachment/router E2E relies on.
Requests that declare the probe tool `acowork_probe_echo` are answered as a
provider probe (tool call first, text on the replay), never from the script.

ponytail: no OpenAI Responses (`/responses`) shape — the Gateway's D10 probe
speaks it, so a probe with `protocol: "responses"` fails loudly here instead
of passing on a fabricated envelope. Add an `responses` branch when a test
actually needs the Responses protocol.
"""
import json
import os
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 29999
CAPTURE = (
    sys.argv[2]
    if len(sys.argv) > 2
    else os.path.join(tempfile.gettempdir(), "acowork-mock-capture.jsonl")
)
SCENARIO_PATH = (
    sys.argv[3]
    if len(sys.argv) > 3
    else os.environ.get("MOCK_OPENAI_SCENARIO", "")
)

CAPTURE_LOCK = threading.Lock()

DEFAULT_TEXT = "收到，看一看这个附件。"
PROBE_TOOL = "acowork_probe_echo"
TOOL_CALL_ID = "call_mock_1"
TOOL_USE_ID = "toolu_mock_1"
USAGE = {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18}


# ── Scripted turns ──────────────────────────────────────────────────────

def load_script():
    if not SCENARIO_PATH:
        return []
    with open(SCENARIO_PATH, "r", encoding="utf-8") as fh:
        raw = json.load(fh)
    turns = raw.get("turns", []) if isinstance(raw, dict) else raw
    return [dict(t) for t in turns]


_lock = threading.Lock()
_turns = load_script()


def take_turn(stream, has_tools, path):
    """First unused turn whose `when` filter matches; unmatched stay queued."""
    with _lock:
        for turn in _turns:
            if turn.get("_used"):
                continue
            when = turn.get("when") or {}
            if "stream" in when and bool(when["stream"]) != stream:
                continue
            if "tools" in when and bool(when["tools"]) != has_tools:
                continue
            # `path` targets one wire protocol: "chat/completions" or "messages".
            if "path" in when and str(when["path"]) not in path:
                continue
            turn["_used"] = True
            return turn
    return None


def is_probe(body):
    for tool in body.get("tools") or []:
        name = tool.get("name") or (tool.get("function") or {}).get("name")
        if name == PROBE_TOOL:
            return True
    return False


def probe_already_answered(body, anthropic):
    """The probe's replay request carries the tool result; the first one does not."""
    for msg in body.get("messages") or []:
        if anthropic:
            content = msg.get("content")
            if isinstance(content, list) and any(
                isinstance(b, dict) and b.get("type") == "tool_result" for b in content
            ):
                return True
        elif msg.get("role") == "tool":
            return True
    return False


def build_reply(body, anthropic, path=""):
    """→ {"text": str, "tool_calls": [...], "stop": str, "fault": dict|None}."""
    if is_probe(body):
        if probe_already_answered(body, anthropic):
            return {"text": "ok"}
        return {"tool_calls": [{"name": PROBE_TOOL, "arguments": {"value": 1}}]}
    turn = take_turn(bool(body.get("stream")), bool(body.get("tools")), path)
    return turn if turn is not None else {"text": DEFAULT_TEXT}


def reply_text(reply):
    return reply.get("text") or ""


def reply_tool_calls(reply):
    out = []
    for call in reply.get("tool_calls") or []:
        args = call.get("arguments")
        if not isinstance(args, str):
            args = json.dumps(args if args is not None else {}, ensure_ascii=False)
        out.append({"name": call.get("name", "unknown"), "arguments": args})
    return out


def reply_stop(reply, anthropic):
    if reply.get("stop"):
        return reply["stop"]
    if not reply.get("tool_calls"):
        return "end_turn" if anthropic else "stop"
    return "tool_use" if anthropic else "tool_calls"


def pieces(text, count=3):
    """Split into `count` non-empty fragments — proves the client reassembles."""
    if not text:
        return []
    size = max(1, -(-len(text) // count))
    return [text[i:i + size] for i in range(0, len(text), size)]


# ── Fault handling ──────────────────────────────────────────────────────

def apply_pre_fault(handler, fault):
    """Faults that fire before any body byte. Returns True if answered."""
    if not fault:
        return False
    kind = fault.get("kind")
    if kind == "slow":
        time.sleep(float(fault.get("delay", 1.0)))
        return False
    if kind == "rate_limit":
        retry_after = int(fault.get("retry_after", 1))
        payload = json.dumps({
            "error": {
                "message": "mock: rate limit reached",
                "type": "rate_limit_error",
                "code": "rate_limit_exceeded",
            }
        }).encode()
        handler.send_response(429)
        handler.send_header("Content-Type", "application/json")
        handler.send_header("Retry-After", str(retry_after))
        handler.send_header("Content-Length", str(len(payload)))
        handler.send_header("Connection", "close")
        handler.end_headers()
        handler.wfile.write(payload)
        handler.close_connection = True
        return True
    return False


# ── SSE transport ───────────────────────────────────────────────────────

class SseWriter:
    """Chunked HTTP/1.1 SSE body.

    Chunked on purpose: cutting the connection mid-stream must be a *protocol
    error* on the client (missing terminating chunk), not a clean EOF — a
    clean EOF reads as "the model finished", which is the opposite of the
    fault being injected.
    """

    def __init__(self, handler, content_type="text/event-stream"):
        self.wfile = handler.wfile
        handler.send_response(200)
        handler.send_header("Content-Type", content_type)
        handler.send_header("Transfer-Encoding", "chunked")
        handler.send_header("Cache-Control", "no-cache")
        handler.send_header("Connection", "close")
        handler.end_headers()
        handler.close_connection = True
        self.sent = 0

    def write(self, text):
        data = text.encode("utf-8")
        self.wfile.write(b"%x\r\n" % len(data) + data + b"\r\n")
        self.wfile.flush()
        self.sent += 1

    def end(self):
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()


def split_budget(events, fault):
    """A `drop` fault keeps only the first `after` events and no terminator."""
    if fault and fault.get("kind") == "drop":
        return events[: int(fault.get("after", 1))]
    return events


# ── OpenAI Chat Completions ─────────────────────────────────────────────

def openai_chunk(model, delta, finish=None):
    return "data: " + json.dumps({
        "id": "chatcmpl-mock",
        "object": "chat.completion.chunk",
        "created": int(time.time()),
        "model": model,
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
    }, ensure_ascii=False) + "\n\n"


def openai_sse_events(body, reply):
    model = body.get("model", "mock-model")
    events = [openai_chunk(model, {"role": "assistant"})]
    for piece in pieces(reply_text(reply)):
        events.append(openai_chunk(model, {"content": piece}))
    for index, call in enumerate(reply_tool_calls(reply)):
        events.append(openai_chunk(model, {"tool_calls": [{
            "index": index,
            "id": TOOL_CALL_ID if index == 0 else f"call_mock_{index + 1}",
            "type": "function",
            "function": {"name": call["name"], "arguments": ""},
        }]}))
        for piece in pieces(call["arguments"]):
            events.append(openai_chunk(model, {"tool_calls": [{
                "index": index,
                "function": {"arguments": piece},
            }]}))
    events.append(openai_chunk(model, {}, reply_stop(reply, anthropic=False)))
    events.append("data: " + json.dumps({
        "id": "chatcmpl-mock", "object": "chat.completion.chunk",
        "created": int(time.time()), "model": model,
        "choices": [], "usage": USAGE,
    }, ensure_ascii=False) + "\n\n")
    events.append("data: [DONE]\n\n")
    return events


def openai_json(body, reply):
    message = {"role": "assistant", "content": reply_text(reply)}
    calls = reply_tool_calls(reply)
    if calls:
        message["tool_calls"] = [{
            "id": TOOL_CALL_ID if i == 0 else f"call_mock_{i + 1}",
            "type": "function",
            "function": {"name": c["name"], "arguments": c["arguments"]},
        } for i, c in enumerate(calls)]
        message["content"] = message["content"] or None
    return {
        "id": "chatcmpl-mock",
        "object": "chat.completion",
        "created": int(time.time()),
        "model": body.get("model", "mock-model"),
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": reply_stop(reply, anthropic=False),
        }],
        "usage": dict(USAGE),
    }


# ── Anthropic Messages ──────────────────────────────────────────────────

ANTHROPIC_USAGE = {"input_tokens": 11, "output_tokens": 7}


def anthropic_event(name, payload):
    return f"event: {name}\ndata: {json.dumps(payload, ensure_ascii=False)}\n\n"


def anthropic_sse_events(body, reply):
    model = body.get("model", "mock-model")
    events = [anthropic_event("message_start", {
        "type": "message_start",
        "message": {
            "id": "msg_mock", "type": "message", "role": "assistant", "model": model,
            "content": [],
            "usage": {"input_tokens": ANTHROPIC_USAGE["input_tokens"], "output_tokens": 1},
        },
    })]
    index = 0
    text = reply_text(reply)
    if text:
        events.append(anthropic_event("content_block_start", {
            "type": "content_block_start", "index": index,
            "content_block": {"type": "text", "text": ""},
        }))
        for piece in pieces(text):
            events.append(anthropic_event("content_block_delta", {
                "type": "content_block_delta", "index": index,
                "delta": {"type": "text_delta", "text": piece},
            }))
        events.append(anthropic_event("content_block_stop", {
            "type": "content_block_stop", "index": index,
        }))
        index += 1
    for i, call in enumerate(reply_tool_calls(reply)):
        events.append(anthropic_event("content_block_start", {
            "type": "content_block_start", "index": index,
            "content_block": {
                "type": "tool_use",
                "id": TOOL_USE_ID if i == 0 else f"toolu_mock_{i + 1}",
                "name": call["name"],
                "input": {},
            },
        }))
        for piece in pieces(call["arguments"]):
            events.append(anthropic_event("content_block_delta", {
                "type": "content_block_delta", "index": index,
                "delta": {"type": "input_json_delta", "partial_json": piece},
            }))
        events.append(anthropic_event("content_block_stop", {
            "type": "content_block_stop", "index": index,
        }))
        index += 1
    events.append(anthropic_event("message_delta", {
        "type": "message_delta",
        "delta": {"stop_reason": reply_stop(reply, anthropic=True)},
        "usage": {"output_tokens": ANTHROPIC_USAGE["output_tokens"]},
    }))
    events.append(anthropic_event("message_stop", {"type": "message_stop"}))
    return events


def anthropic_json(body, reply):
    content = []
    text = reply_text(reply)
    if text:
        content.append({"type": "text", "text": text})
    for i, call in enumerate(reply_tool_calls(reply)):
        try:
            args = json.loads(call["arguments"])
        except json.JSONDecodeError:
            args = {}
        content.append({
            "type": "tool_use",
            "id": TOOL_USE_ID if i == 0 else f"toolu_mock_{i + 1}",
            "name": call["name"],
            "input": args,
        })
    return {
        "id": "msg_mock",
        "type": "message",
        "role": "assistant",
        "model": body.get("model", "mock-model"),
        "content": content,
        "stop_reason": reply_stop(reply, anthropic=True),
        "usage": dict(ANTHROPIC_USAGE),
    }


# ── HTTP plumbing ───────────────────────────────────────────────────────

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_POST(self):  # noqa: N802 — http.server API
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b""
        try:
            body = json.loads(raw or b"{}")
        except json.JSONDecodeError:
            body = {"_unparsed": raw.decode("utf-8", "replace")}

        # One line per call, so a turn's prompt can be diffed against the next.
        # The lock is the point: ThreadingHTTPServer serves the probe and the
        # session's turns in parallel, and two unlocked appends split one row
        # across two lines — unparseable for the test that asserts on it.
        line = json.dumps({"ts": time.time(), "path": self.path, "body": body},
                          ensure_ascii=False) + "\n"
        with CAPTURE_LOCK:
            with open(CAPTURE, "a", encoding="utf-8") as fh:
                fh.write(line)

        path = self.path.split("?")[0].rstrip("/")
        if path.endswith("/messages"):
            self._answer(body, anthropic=True, path=path)
        elif path.endswith("/chat/completions"):
            self._answer(body, anthropic=False, path=path)
        else:
            self._json(404, {"error": {"message": f"mock: unknown route {path}"}})

    def _answer(self, body, anthropic, path):
        reply = build_reply(body, anthropic, path)
        fault = reply.get("fault")
        if apply_pre_fault(self, fault):
            return
        if not body.get("stream"):
            payload = anthropic_json(body, reply) if anthropic else openai_json(body, reply)
            if fault and fault.get("kind") == "drop":
                # Announce the full body, then hang up half-way.
                blob = json.dumps(payload, ensure_ascii=False).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(blob)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(blob[: len(blob) // 2])
                self.close_connection = True
                return
            self._json(200, payload)
            return

        events = anthropic_sse_events(body, reply) if anthropic else openai_sse_events(body, reply)
        sse = SseWriter(self)
        for event in split_budget(events, fault):
            sse.write(event)
        if not (fault and fault.get("kind") == "drop"):
            sse.end()

    def _json(self, status, payload):
        blob = json.dumps(payload, ensure_ascii=False).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(blob)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(blob)
        self.close_connection = True

    def do_GET(self):  # noqa: N802
        # Some clients probe /v1/models before the first call.
        self._json(200, {"object": "list", "data": [
            {"id": "mock-model", "object": "model", "owned_by": "mock"}]})

    def log_message(self, *_args):
        pass


if __name__ == "__main__":
    print(f"mock openai on 127.0.0.1:{PORT}, capturing to {CAPTURE}"
          f"{f', scenario {SCENARIO_PATH}' if SCENARIO_PATH else ''}", flush=True)
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
