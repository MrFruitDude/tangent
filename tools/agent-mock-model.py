#!/usr/bin/env python3
"""A scripted stand-in model for agent evidence runs: never a real model.

Speaks the Anthropic Messages API (POST .../v1/messages) and follows Tangent's agent tool
protocol (server/src/agent/mod.rs): it answers with `<tool name="…">{json}</tool>` lines, reads
the `<result>` blocks it gets back, then writes a Markdown answer from them. What it does depends
on the first question of the conversation:

  find / search / about <word>      search_issues, then list what came back
  <selection> … file / issue        create_issue from the selected text, then name the new issue
  project called <name>             create_project, then create_milestone on it
  summarize / risk + project        list_projects, get_project on the first one, then sum it up
  customer requests from <name>     get_customer_requests for that customer, then sum them up
  ready-to-post (inline @Tangent)   no tools: action items for the page in the system prompt
  several queued messages           acknowledge each follow-up
  save … as a … skill               save_skill from the chat's first question (shared with a team when asked)
  a /command (the skill's steps)    search_issues for the skill's first quoted word, then answer by its steps
  a request naming a listed skill   use_skill, then answer by its steps (the agent picks a skill itself)
  a project draft in the context    search_issues, then update_project_draft with a brief, plan and milestones
  anything else                     a short plain answer

When the request offers tools natively (Anthropic Messages `tools`), a reply made only of tool
lines goes back as `tool_use` blocks, and `tool_result` blocks are read like `<result>` text.

Usage: tools/agent-mock-model.py <port> <log file>
Each request is logged as one line (the question, the step, the guidance headings the system
prompt carried). While a file `<log file>.slow` exists, every answer waits 3 seconds.
"""
import json
import os
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
LOG = sys.argv[2]


def results(text):
    out = {}
    for name, body in re.findall(r'<result name="([a-z_]+)">(.*?)</result>', text, re.S):
        try:
            out[name] = json.loads(body)
        except ValueError:
            out[name] = body
    return out


def as_text(messages, m):
    """A message's content as text; native tool results read like the text protocol's."""
    c = m.get("content")
    if isinstance(c, str):
        return c
    names = {b.get("id"): b.get("name") for x in messages if isinstance(x.get("content"), list) for b in x["content"] if b.get("type") == "tool_use"}
    out = []
    for b in c or []:
        if b.get("type") == "tool_result":
            tag = "error" if b.get("is_error") else "result"
            body = b.get("content")
            if isinstance(body, list):
                body = "".join(x.get("text", "") for x in body)
            out.append(f'<{tag} name="{names.get(b.get("tool_use_id"), "")}">{body}</{tag}>')
        elif b.get("type") == "text":
            out.append(b.get("text", ""))
    return "\n".join(out)


def skill_steps(text):
    m = re.search(r"<skill>\n(.*?)\n</skill>", text, re.S)
    return m.group(1).strip() if m else ""


def answer(system, messages):
    users = [as_text(messages, m) for m in messages if m.get("role") == "user"]
    questions = [m["content"] for m in messages if m.get("role") == "user" and isinstance(m.get("content"), str)]
    task = questions[-1] if questions else ""
    first = questions[0] if questions else ""
    last = users[-1] if users else ""
    # Steps taken since the question being answered.
    asked_at = max((i for i, m in enumerate(messages) if m.get("role") == "user" and isinstance(m.get("content"), str)), default=0)
    step = sum(1 for m in messages[asked_at:] if m.get("role") == "assistant")
    got = results(last)
    low = task.lower()
    if re.search(r"save (this|the) chat as a new .*skill", low):
        if step == 0:
            topic = re.sub(r"[^A-Za-z0-9 ]", "", first).strip()
            words = topic.split()
            name = " ".join(words[:4]).capitalize() if words else "Saved chat"
            team = re.search(r"shared with the ([A-Z0-9]+) team", task)
            args = {"name": name, "description": f"Repeat: {topic[:60]}", "instructions": f"1. {first.strip()}\n2. List what you find with identifiers and status.\n3. End with one line of next steps."}
            if team:
                args["team"] = team.group(1)
            return '<tool name="save_skill">' + json.dumps(args) + "</tool>"
        saved = got.get("save_skill") or {}
        if not saved:
            return "I couldn't save that skill: " + re.sub(r"<[^>]+>", "", last)[:120]
        where = f" for the {saved['team']['key']} team" if isinstance(saved.get("team"), dict) else " (only you can run it)"
        return f"Saved it as **/{saved.get('command')}**{where}. Type /{saved.get('command')} in a chat to run it again."
    if task.startswith("Run my saved skill"):
        name = re.search(r"“([^”]*)”", task).group(1)
        steps = skill_steps(task)
        if step == 0:
            word = re.search(r"(?:about|for)\s+([A-Za-z0-9-]+)", steps)
            return '<tool name="search_issues">' + json.dumps({"text": word.group(1) if word else "sync"}) + "</tool>"
        found = (got.get("search_issues") or {}).get("issues") or []
        lines = "\n".join(f"- **{i['identifier']}** {i['title']} ({i['state']})" for i in found[:5]) or "- nothing matched"
        return f"Ran **{name}**:\n\n{lines}\n\nNext: pick an owner for the oldest one."
    listed = re.findall(r"^- /([a-z0-9-]+) \(([^)]*)\)", system, re.M)
    picked = next((cmd for cmd, name in listed if name.lower() in low or cmd.replace("-", " ") in low), None)
    if picked and "save" not in low:
        if step == 0:
            return '<tool name="use_skill">' + json.dumps({"skill": picked}) + "</tool>"
        k = got.get("use_skill") or {}
        steps = k.get("instructions", "") if isinstance(k, dict) else ""
        return f"I used your skill **/{picked}**. Following its steps:\n\n" + "\n".join(f"- {l.lstrip('0123456789. ')}" for l in steps.splitlines() if l.strip())
    if "a new project they are shaping with you" in system:
        if step == 0:
            word = re.search(r"(?:about|for|on)\s+(?:the\s+)?([A-Za-z0-9-]+)", task)
            return '<tool name="search_issues">' + json.dumps({"text": word.group(1) if word else "sync"}) + "</tool>"
        if step == 1:
            found = (got.get("search_issues") or {}).get("issues") or []
            refs = ", ".join(i["identifier"] for i in found[:4]) or "none yet"
            topic = re.search(r"(?:about|for|on)\s+(?:the\s+)?([A-Za-z0-9 -]+)", task)
            topic = (topic.group(1) if topic else "the work").strip().rstrip(".")
            args = {
                "name": f"{topic[:1].upper()}{topic[1:]} reliability",
                "teams": ["TNG"],
                "target_date": "2027-03-31",
                "brief": f"**Problem.** {topic[:1].upper()}{topic[1:]} breaks in ways people notice: related issues {refs}.\n\n**Goal.** Make it dependable and measurable.\n\n**Success.** No open urgent issues about it for four weeks.",
                "plan": "1. **Triage** the open issues and confirm each repro.\n2. **Fix** the top causes behind a flag.\n3. **Verify** with a week of dogfooding, then remove the flag.",
                "milestones": [{"name": "Repros confirmed", "target_date": "2027-01-31"}, {"name": "Fixes shipped", "target_date": "2027-03-15"}],
            }
            return '<tool name="update_project_draft">' + json.dumps(args) + "</tool>"
        return "I drafted the brief, a three-step plan and two milestones from the related issues. Edit anything on the right, then publish when it looks right."
    if "were sent while you were busy" in last:
        asks = [l.strip() for l in last.split("\n") if l.strip() and not l.startswith("(")]
        return "Picking up your follow-ups:\n\n" + "\n".join(f"- {a}" for a in asks)
    if "ready-to-post" in last and "looking at project" in system:
        name = re.search(r"looking at project “([^”]*)”", system).group(1)
        return (f"**Goals for {name}**\n\n1. Ship the first three connectors with setup under five minutes.\n"
                "2. Every connector syncs both ways within a minute.\n3. Zero data loss across a week of dogfooding.")
    if "ready-to-post" in last:
        m = re.search(r"looking at issue (\S+) “([^”]*)”", system)
        about = f"{m.group(1)} {m.group(2)}" if m else "this page"
        return (f"**Status:** {about} is in progress; the repro is confirmed.\n\n"
                "**Action items**\n- [ ] Reproduce on the latest build\n- [ ] Add a regression test\n- [ ] Ship the fix behind the sync flag")
    if "<selection>" in task and ("issue" in low or "file" in low):
        if step == 0:
            sel = re.search(r"<selection>\n(.*?)\n</selection>", task, re.S).group(1).strip()
            title = sel.split("\n")[0][:80].rstrip(".")
            return '<tool name="create_issue">' + json.dumps({"team": "TNG", "title": title, "priority": "high", "description": f"> {sel}\n\nFiled from a selection."}) + "</tool>"
        made = got.get("create_issue") or {}
        return f"Filed **{made.get('identifier', '?')}** {made.get('title', '')} in Todo with high priority."
    named = re.search(r"project called ([^.,\n]+)", task)
    if named:
        name = named.group(1).strip()
        if step == 0:
            return '<tool name="create_project">' + json.dumps({"name": name, "teams": ["TNG"], "status": "planned", "lead": "me", "target_date": "2027-03-31"}) + "</tool>"
        if step == 1:
            return '<tool name="create_milestone">' + json.dumps({"project": name, "name": "Private beta", "target_date": "2027-02-15"}) + "</tool>"
        return f"Created the project **{name}** (planned, target 2027-03-31) with the milestone **Private beta** on 2027-02-15. You lead it."
    if "customer request" in low:
        name = re.search(r"(?:from|for|of)\s+([A-Z][A-Za-z0-9 .-]*[A-Za-z0-9])", task)
        if step == 0:
            return '<tool name="get_customer_requests">' + json.dumps({"customer": name.group(1) if name else ""}) + "</tool>"
        r = got.get("get_customer_requests") or {}
        if not r:
            return "I couldn't read the customer requests: " + re.sub(r"<[^>]+>", "", last)[:120]
        lines = [f"- **{q['on']}** ({q.get('status') or '?'}){' · important' if q.get('important') else ''}: “{q['quote']}”" for q in (r.get("requests") or [])[:8]]
        return f"**{', '.join(r.get('customers') or [])}** made {r.get('count')} requests, {r.get('important')} marked important:\n\n" + "\n".join(lines)
    if ("summar" in low or "risk" in low) and "project" in low:
        if step == 0:
            return '<tool name="list_projects">{}</tool>'
        if step == 1:
            projects = got.get("list_projects") or []
            first = projects[0]["name"] if projects else "none"
            return '<tool name="get_project">' + json.dumps({"project": first}) + "</tool>"
        p = got.get("get_project") or {}
        counts = ", ".join(f"{n} {t}" for t, n in (p.get("issues_by_status_type") or {}).items())
        ms = ", ".join(m["name"] for m in p.get("milestones") or [])
        return (f"**{p.get('name')}** is {p.get('status')} ({p.get('issue_count')} issues: {counts}).\n\n"
                f"- Milestones: {ms or 'none'}\n- Lead: {p.get('lead') or 'nobody'}\n- Target: {p.get('target_date') or 'not set'}")
    word = re.search(r"(?:about|for|mention(?:ing)?)\s+[“\"]?([A-Za-z0-9-]+)", task)
    if word or "find" in low or "search" in low:
        if step == 0:
            return '<tool name="search_issues">' + json.dumps({"text": word.group(1) if word else task.split()[-1]}) + "</tool>"
        found = (got.get("search_issues") or {}).get("issues") or []
        if not found:
            return "I couldn't find any issues about that."
        lines = [f"- **{i['identifier']}** {i['title']} ({i['state']})" for i in found[:6]]
        return f"I found {len(found)} issue{'s' if len(found) != 1 else ''}:\n\n" + "\n".join(lines)
    return "Got it."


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
        native = bool(body.get("tools"))
        text = answer(system, messages)
        heads = [h for h in ("Workspace guidance", "personal guidance", "Channel guidance", "Context") if h in system]
        guidance = re.findall(r"## [^\n]*guidance\n[^\n]*\n([^\n]*)", system)
        users = [m["content"] for m in messages if m.get("role") == "user" and isinstance(m.get("content"), str)] or [""]
        with open(LOG, "a") as f:
            f.write(f"step={sum(1 for m in messages if m.get('role') == 'assistant')} ask={users[0][:60]!r} sections={heads} guidance={guidance} -> {text[:70]!r}\n")
        if os.path.exists(LOG + ".slow"):
            time.sleep(3)
        content = [{"type": "text", "text": text}]
        calls = re.findall(r'^<tool name="([a-z_]+)">(.*)</tool>$', text.strip(), re.M)
        if native and calls and len(calls) == len([l for l in text.strip().splitlines() if l.strip()]):
            content = [{"type": "tool_use", "id": f"toolu_{int(time.time() * 1000)}_{i}", "name": n, "input": json.loads(a) if a.strip() else {}} for i, (n, a) in enumerate(calls)]
        out = {"content": content, "stop_reason": "tool_use" if content[0]["type"] == "tool_use" else "end_turn", "usage": {"input_tokens": 900 + len(system) // 4, "output_tokens": 120}}
        data = json.dumps(out).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
