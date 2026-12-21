#!/usr/bin/env python3
"""A stand-in model provider for evidence runs: never a real model.

Answers the three shapes the AI gateway speaks (server/src/ai/providers.rs):
  POST .../responses          OpenAI Responses API
  POST .../messages           Anthropic Messages API (also Bedrock's /anthropic/v1/messages)
  POST .../chat/completions   OpenAI-compatible chat completions (open-weight servers)

Usage: tools/ai-mock-provider.py <port> <log file>
Input tokens grow with the prompt (1,000 + 20 per character), output is 600. A key containing
"bad" gets HTTP 401. Each request is logged as one line: path, auth style, the key's last 8 characters, model,
input tokens.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
LOG = sys.argv[2]


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            body = {}
        key = self.headers.get("x-api-key") or self.headers.get("authorization") or ""
        auth = "x-api-key" if self.headers.get("x-api-key") else ("bearer" if key else "none")
        msgs = body.get("messages") or body.get("input") or []
        chars = sum(len(m.get("content", "")) for m in msgs if isinstance(m, dict) and isinstance(m.get("content"), str))
        tokens_in, tokens_out = 1000 + 20 * chars, 600
        with open(LOG, "a") as f:
            f.write(f"{self.path} auth={auth} key=…{key[-8:]} model={body.get('model')} in={tokens_in}\n")
        if "bad" in key:
            return self.reply(401, {"error": {"message": "invalid API key"}})
        if self.path.endswith("/responses"):
            out = {"output": [{"type": "message", "content": [{"type": "output_text", "text": "Done (mock Responses API)."}]}],
                   "usage": {"input_tokens": tokens_in, "output_tokens": tokens_out}}
        elif self.path.endswith("/messages"):
            out = {"content": [{"type": "text", "text": "Done (mock Messages API)."}],
                   "usage": {"input_tokens": tokens_in, "output_tokens": tokens_out}}
        else:
            out = {"choices": [{"message": {"content": "Done (mock chat completions)."}}],
                   "usage": {"prompt_tokens": tokens_in, "completion_tokens": tokens_out}}
        self.reply(200, out)

    def reply(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
