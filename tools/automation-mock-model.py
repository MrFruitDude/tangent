#!/usr/bin/env python3
"""A scripted stand-in model for automation evidence runs: never a real model.

Speaks the Anthropic Messages API (POST .../v1/messages) with native tool calls: when the request
offers tools it answers with `tool_use` blocks, reads the `tool_result` blocks it gets back, then
writes a short Markdown report. What it does depends on the run's prompt
(server/src/automations/runs.rs):

  instructions mention priority + comment   update_issue (priority high) and add_comment on the run's issue
  instructions mention digest               search_issues, then a digest of what came back
  a webhook body with "alert"               create_issue "Alert: <alert>" (urgent)
  a pull request run                        a QA checklist for the pull request, no tools
  a <selection> (follow-up about a run)     explains the run
  an automation-drafting request            a JSON draft: name, instructions and a weekly trigger (AUTO-04)
  "turn ... into an automation" in a chat   create_automation with a Monday schedule (AUTO-03)
  instructions mention "always fail"        HTTP 400, so the run fails (AUTO-27)
  instructions with "CALL <tool> <json>"    those tool calls, one per step, then a list of what each returned
                                            (automations-access: refusals show as "refused: …")
  anything else                             a short plain answer

Usage: tools/automation-mock-model.py <port> <log file>
Each request is logged as one line. While `<log file>.slow` exists, every answer waits the seconds
written in it (3 when empty).
"""
import json
import os
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
LOG = sys.argv[2]


def text_of(content):
    if isinstance(content, str):
        return content
    out = []
    for b in content or []:
        if b.get("type") == "text":
            out.append(b.get("text", ""))
        elif b.get("type") == "tool_result":
            c = b.get("content")
            out.append(c if isinstance(c, str) else json.dumps(c))
    return "\n".join(out)


def results(messages):
    out = {}
    names = {}
    for m in messages:
        if isinstance(m.get("content"), list):
            for b in m["content"]:
                if b.get("type") == "tool_use":
                    names[b["id"]] = b["name"]
                if b.get("type") == "tool_result":
                    c = b.get("content")
                    try:
                        out[names.get(b.get("tool_use_id"), "?")] = json.loads(c) if isinstance(c, str) else c
                    except ValueError:
                        out[names.get(b.get("tool_use_id"), "?")] = c
    return out


def tool(name, args, n):
    return {"type": "tool_use", "id": f"toolu_{n}_{name}", "name": name, "input": args}


def answer(system, messages):
    """(list of content blocks, log summary)."""
    first = text_of(messages[0]["content"]) if messages else ""
    step = sum(1 for m in messages if m.get("role") == "assistant")
    got = results(messages)
    low = first.lower()
    say = lambda t: ([{"type": "text", "text": t}], t[:70])
    # Authoring (automations-authoring): drafts from a prompt, and a chat turned into an automation.
    if "you draft automations for tangent" in system.lower():
        zone = (re.search(r"Today is (\S+) \(([^)]+)\)", system) or [None, None, None])
        today, tz = (zone[1], zone[2]) if zone[0] else ("2026-12-14", "UTC")
        draft = {"name": "Weekly wins", "description": "A Monday summary of what the team finished",
                 "instructions": "Every Monday, list the issues the team completed in the last 7 days, grouped by project, and post a short summary with the three most important ones first.",
                 "trigger": {"type": "schedule", "schedule": {"frequency": "weekly", "interval": 1, "start_date": today, "time": "09:00", "timezone": tz, "weekdays": [1]}}}
        return say(json.dumps(draft))
    last = messages[-1] if messages else {}
    last_text = last.get("content") if isinstance(last.get("content"), str) else " ".join(b.get("text", "") for b in (last.get("content") or []) if b.get("type") == "text")
    last_is_result = any(b.get("type") == "tool_result" for b in (last.get("content") or []) if isinstance(last.get("content"), list))
    if "into an automation" in (last_text or "").lower() and not last_is_result:
        return ([tool("create_automation", {"name": "Stale bug sweep", "description": "Weekly check for bugs nobody touched",
                                            "instructions": "Every Monday, search open bugs with no activity in 14 days, comment on each asking the assignee for a status, and list them in your answer.",
                                            "team": "TNG", "trigger": {"type": "schedule", "schedule": {"frequency": "weekly", "interval": 1, "start_date": time.strftime("%Y-%m-%d"), "time": "09:00", "timezone": "Europe/Zurich", "weekdays": [1]}}}, step)],
                "create_automation")
    if last_is_result and "create_automation" in got:
        made = got.get("create_automation") or {}
        return say(f"I saved **{made.get('name', 'the automation')}** as a draft in {made.get('place', 'your team')}. Review it under Automations › Drafts and choose Create automation when it looks right.")
    if "<selection>" in first:
        m = re.search(r"Changed: updated issue (\S+)", first)
        ident = m.group(1) if m else "the issue"
        return say(f"I set **{ident}** to High because it arrived in triage with the Bug label and no priority, "
                   "and I asked for steps to reproduce because the report had none. Change the instructions if bugs should start lower.")
    instr = first.split("## Why this run started")[0].lower()
    calls = re.findall(r"^CALL (\w+) (\{.*\})\s*$", first.split("## Why this run started")[0], re.M)
    if calls:
        if step < len(calls):
            name, args = calls[step]
            return ([tool(name, json.loads(args), step)], f"{name} (call {step + 1} of {len(calls)})")
        lines = []
        for m in messages:
            if isinstance(m.get("content"), list):
                for b in m["content"]:
                    if b.get("type") == "tool_result":
                        c = b.get("content") if isinstance(b.get("content"), str) else json.dumps(b.get("content"))
                        lines.append(("- refused: " if b.get("is_error") else "- done: ") + c[:160])
        return say("**What happened:**\n" + "\n".join(lines))
    slack = re.search(r"Slack workspace \S+, channel .+? \((\w+)\), message ts ([\d.]+)", first)
    if slack and "slack_post_message" in instr and "only respond to questions" in instr:
        if step == 0:
            return ([tool("search_issues", {"text": "sync"}, step)], "search_issues sync")
        if step == 1:
            found = (got.get("search_issues") or {}).get("issues") or []
            text = "Sync issues: " + ", ".join(i["identifier"] for i in found[:3]) if found else "Which sync issue do you mean?"
            return ([tool("slack_post_message", {"channel": slack[1], "thread_ts": slack[2], "text": text}, step)], "answer in Slack thread")
        return say("Looked up sync issues and replied in the original Slack thread.")
    if "priority" in instr and "comment" in instr:
        m = re.search(r"The issue: (\S+) “", first)
        ident = m.group(1) if m else "TNG-1"
        if step == 0:
            return ([tool("update_issue", {"issue": ident, "priority": "high"}, step),
                     tool("add_comment", {"issue": ident, "body": "Thanks for the report! Could you add steps to reproduce, what you expected and what happened instead?"}, step)],
                    f"update_issue+add_comment {ident}")
        return say(f"Set **{ident}** to High and asked the reporter for steps to reproduce.")
    if "digest" in instr:
        if step == 0:
            return ([tool("search_issues", {"text": "sync"}, step)], "search_issues sync")
        found = (got.get("search_issues") or {}).get("issues") or []
        lines = "\n".join(f"- **{i['identifier']}** {i['title']}" for i in found[:5])
        return say(f"**Bug digest:** {len(found)} open issues mention sync.\n\n{lines}")
    alert = re.search(r'"alert":\s*"([^"]+)"', first)
    if alert:
        if step == 0:
            return ([tool("create_issue", {"team": "TNG", "title": f"Alert: {alert.group(1)}", "priority": "urgent",
                                           "description": "Filed by the alerts automation from a webhook."}, step)], "create_issue alert")
        made = got.get("create_issue") or {}
        return say(f"Filed **{made.get('identifier', '?')}** {made.get('title', '')} as urgent.")
    if "repository " in low and "pull request" in low:
        n = re.search(r"pull request (\d+)", first)
        return say(f"**QA checklist for pull request #{n.group(1) if n else '?'}**\n\n- [ ] Sign in and out\n- [ ] Sync after the laptop sleeps\n- [ ] Offline edits survive a restart")
    if "started matching" in low:
        m = re.search(r"The issue: (\S+) “", first)
        return say(f"{m.group(1) if m else 'The issue'} is urgent now. Nothing else to do.")
    return say("Done.")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            body = {}
        system = body.get("system") or ""
        messages = body.get("messages") or []
        first_text = text_of(messages[0]["content"]) if messages else ""
        if "always fail" in first_text.split("## Why this run started")[0].lower():
            with open(LOG, "a") as f:
                f.write("refused: always fail -> HTTP 400\n")
            data = json.dumps({"type": "error", "error": {"type": "invalid_request_error", "message": "The request was refused by the model provider."}}).encode()
            self.send_response(400)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        blocks, summary = answer(system, messages)
        first = text_of(messages[0]["content"]) if messages else ""
        with open(LOG, "a") as f:
            f.write(f"step={sum(1 for m in messages if m.get('role') == 'assistant')} tools={len(body.get('tools') or [])} "
                    f"thinking={json.dumps(body.get('thinking'))} max_tokens={body.get('max_tokens')} "
                    f"extra_tools={[t['name'] for t in body.get('tools') or [] if t['name'] in ('web_fetch', 'read_code', 'read_pull_request', 'start_coding_session', 'list_suspended_users', 'reactivate_user')]} "
                    f"ask={first.splitlines()[0][:70] if first else ''!r} -> {summary!r}\n")
        if os.path.exists(LOG + ".slow"):
            try:
                time.sleep(float(open(LOG + ".slow").read().strip() or 3))
            except ValueError:
                time.sleep(3)
        stop = "tool_use" if any(b["type"] == "tool_use" for b in blocks) else "end_turn"
        out = {"content": blocks, "stop_reason": stop, "usage": {"input_tokens": 900 + len(system) // 4, "output_tokens": 120}}
        data = json.dumps(out).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
