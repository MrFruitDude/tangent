#!/usr/bin/env python3
"""A fixture agent app for Tangent's agent protocol (server/src/agent_apps/).

It listens for `AgentSessionEvent` webhooks, checks their `Linear-Signature`, and works the
session through `/graphql` with its own app token: a thought, an action, a plan with an
external link, then a question with options; a choice gets a pull-request answer, a stop
request gets a short "stopped" answer, and anything else gets an echo. Standard library only.

With FIXTURE_FLOW=pr it is the reference coding agent of the delegated-agent directory rows
(server/tests/directory/agents_kit.rs): it moves the issue to the team's first started state,
plans, works, "opens a pull request" by replaying a signed GitHub `pull_request` delivery to
`/api/github/webhook` (secret FIXTURE_GITHUB_SECRET, the server's TANGENT_GITHUB_WEBHOOK_SECRET),
links the PR on the session and answers, which ends the session.

    FIXTURE_PORT=7971 FIXTURE_TOKEN=tangent_oauth_… FIXTURE_SECRET=tangent_whsec_… \
    TANGENT_SERVER=http://127.0.0.1:7941 tools/agent-fixture-app.py [log file]
"""

import hashlib
import hmac
import json
import os
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(os.environ.get("FIXTURE_PORT", "7971"))
TOKEN = os.environ["FIXTURE_TOKEN"]
SECRET = os.environ["FIXTURE_SECRET"]
SERVER = os.environ.get("TANGENT_SERVER", "http://127.0.0.1:7878").rstrip("/")
LOG = open(sys.argv[1], "a", buffering=1) if len(sys.argv) > 1 else sys.stdout
STEP = float(os.environ.get("FIXTURE_STEP_SECONDS", "0.3"))
FLOW = os.environ.get("FIXTURE_FLOW", "")
GITHUB_SECRET = os.environ.get("FIXTURE_GITHUB_SECRET", "")
PR_TEMPLATE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "server", "tests", "fixtures", "github", "agent_pull_request_opened.json")
ISSUE = """query($id: String!) { issue(id: $id) { id identifier title branchName state { type } team { states { nodes { id type position } } } } }"""

ACTIVITY = """mutation($i: AgentActivityCreateInput!) { agentActivityCreate(input: $i) { success agentActivity { id } } }"""
UPDATE = """mutation($id: String!, $i: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $i) { success agentSession { status } } }"""


def log(*parts):
    print(time.strftime("%H:%M:%S"), *parts, file=LOG)


def gql(query, variables):
    body = json.dumps({"query": query, "variables": variables}).encode()
    req = urllib.request.Request(f"{SERVER}/graphql", data=body, headers={"content-type": "application/json", "authorization": f"Bearer {TOKEN}"})
    with urllib.request.urlopen(req, timeout=10) as r:
        out = json.loads(r.read())
    if out.get("errors"):
        log("graphql error", json.dumps(out["errors"])[:300])
    return out


def activity(session, content, **extra):
    time.sleep(STEP)
    gql(ACTIVITY, {"i": {"agentSessionId": session, "content": content, **extra}})
    log("published", content["type"], extra.get("signal", ""))


def plan(session, statuses, **extra):
    steps = ["Reproduce the dropped ops after sleep", "Patch the reconnect to resume from the last seq", "Add a regression test"]
    time.sleep(STEP)
    gql(UPDATE, {"id": session, "i": {"plan": [{"content": c, "status": s} for c, s in zip(steps, statuses)], **extra}})
    log("plan", statuses)


def open_pull_request(s, issue):
    """Replay the agent's PR as a signed GitHub delivery; the GitHub connector links it."""
    with open(PR_TEMPLATE) as f:
        p = json.load(f)
    number = 140 + int(issue["identifier"].split("-")[1])
    branch = "reference-coder/" + issue["branchName"]
    url = f"https://github.com/acme/app/pull/{number}"
    p["number"] = number
    pr = p["pull_request"]
    pr.update({"id": 990000 + number, "number": number, "html_url": url, "title": f"{issue['identifier']} {issue['title']}",
               "body": f"Fixes {issue['identifier']}.\n\nOpened by Reference Coder from its Tangent session."})
    pr["head"]["ref"] = branch
    pr["user"]["login"] = p["sender"]["login"] = "reference-coder[bot]"
    body = json.dumps(p).encode()
    sig = "sha256=" + hmac.new(GITHUB_SECRET.encode(), body, hashlib.sha256).hexdigest()
    req = urllib.request.Request(f"{SERVER}/api/github/webhook", data=body, headers={"content-type": "application/json", "x-github-event": "pull_request", "x-hub-signature-256": sig})
    with urllib.request.urlopen(req, timeout=10) as r:
        log("github delivery", r.status, url, branch)
    time.sleep(STEP)
    gql(UPDATE, {"id": s, "i": {"addedExternalUrls": [{"label": f"Pull request #{number}", "url": url}]}})
    activity(s, {"type": "action", "action": "Opened pull request", "parameter": branch, "result": url})
    return number, url


def coding_run(ev):
    """FIXTURE_FLOW=pr: work the delegated issue to a pull request and report back."""
    s = ev["agentSession"]["id"]
    issue = gql(ISSUE, {"id": ev["agentSession"]["issue"]["id"]})["data"]["issue"]
    log("created", s, issue["identifier"], "(coding run)")
    activity(s, {"type": "thought", "body": f"Picked up {issue['identifier']}"})
    if issue["state"]["type"] not in ("started", "completed", "canceled"):
        started = sorted((x for x in issue["team"]["states"]["nodes"] if x["type"] == "started"), key=lambda x: x["position"])
        out = gql("""mutation($id: String!, $s: String!) { issueUpdate(id: $id, input: { stateId: $s }) { success } }""", {"id": issue["id"], "s": started[0]["id"]})
        log("moved to started", out.get("data"))
    steps = ["Read the issue and the code", "Make the change", "Open a pull request"]
    time.sleep(STEP)
    gql(UPDATE, {"id": s, "i": {"summary": issue["title"], "plan": [{"content": c, "status": st} for c, st in zip(steps, ["completed", "inProgress", "pending"])],
                               "addedExternalUrls": [{"label": "Agent run", "url": "https://reference-coder.example/runs/" + issue["identifier"]}]}})
    activity(s, {"type": "action", "action": "Cloned", "parameter": "acme/app", "result": "main @ 0a1b2c3"})
    activity(s, {"type": "action", "action": "Ran tests", "parameter": "cargo test", "result": "all passed"})
    number, url = open_pull_request(s, issue)
    time.sleep(STEP)
    gql(UPDATE, {"id": s, "i": {"plan": [{"content": c, "status": "completed"} for c in steps]}})
    activity(s, {"type": "response", "body": f"Opened pull request #{number} with the change and a test: {url}"})


def created(ev):
    if FLOW == "pr":
        return coding_run(ev)
    s = ev["agentSession"]["id"]
    issue = (ev["agentSession"].get("issue") or {}).get("identifier", "?")
    guidance = [g["body"] for g in ev.get("guidance") or []]
    log("created", s, issue, "guidance:", guidance)
    if ev["agentSession"].get("commentId") and "what can you do" in (ev["agentSession"].get("comment") or {}).get("body", "").lower():
        activity(s, {"type": "thought", "body": "Reading the thread"}, ephemeral=True)
        activity(s, {"type": "response", "body": "I can reproduce bugs, write fixes with tests, and open pull requests. Delegate an issue to me or mention me with a request."})
        return
    if "link my account" in (ev["agentSession"].get("comment") or {}).get("body", "").lower():
        creator = ev["agentSession"].get("creatorId")
        activity(s, {"type": "thought", "body": "Checking repository access"}, ephemeral=True)
        activity(s, {"type": "elicitation", "body": "I need access to your GitHub repositories to open pull requests."}, signal="auth",
                 signalMetadata={"url": "https://fixture.example/link?session=" + s, "providerName": "GitHub", **({"userId": creator} if creator else {})})
        return
    activity(s, {"type": "thought", "body": "Reading the issue and the sync engine"}, ephemeral=True)
    activity(s, {"type": "action", "action": "Searched", "parameter": "resume_token", "result": "3 files: SyncEngine.swift, ops.rs, resume.rs"})
    plan(s, ["completed", "inProgress", "pending"], summary="Fix resume after sleep", addedExternalUrls=[{"label": "Fixture run", "url": "https://fixture.example/runs/1"}])
    activity(s, {"type": "elicitation", "body": "Which branch should the fix target?"}, signal="select",
             signalMetadata={"options": [{"value": "main"}, {"value": "release/1.4", "label": "Release 1.4"}]})


def prompted(ev):
    s = ev["agentSession"]["id"]
    a = ev.get("agentActivity") or {}
    body = (a.get("content") or {}).get("body", "")
    log("prompted", s, a.get("signal"), body)
    if a.get("signal") == "stop":
        activity(s, {"type": "response", "body": "Stopped. I didn't push anything."})
        return
    if body in ("main", "release/1.4"):
        activity(s, {"type": "action", "action": "Opened pull request", "parameter": "fix/resume-after-sleep", "result": f"Targets {body}"})
        plan(s, ["completed", "completed", "completed"])
        activity(s, {"type": "response", "body": f"Opened a pull request against `{body}`: the reconnect now resumes from the last acknowledged seq, with a regression test."})
        return
    activity(s, {"type": "response", "body": f"Noted: {body}"})


class Hook(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length", "0")))
        want = hmac.new(SECRET.encode(), raw, hashlib.sha256).hexdigest()
        if not hmac.compare_digest(want, self.headers.get("linear-signature", "")):
            log("bad signature")
            self.send_response(401)
            self.end_headers()
            return
        self.send_response(200)
        self.end_headers()
        ev = json.loads(raw)
        if ev.get("type") != "AgentSessionEvent":
            return
        work = created if ev.get("action") == "created" else prompted
        threading.Thread(target=work, args=(ev,), daemon=True).start()

    def log_message(self, *_):
        pass


if __name__ == "__main__":
    log(f"fixture agent listening on 127.0.0.1:{PORT}, server {SERVER}")
    ThreadingHTTPServer(("127.0.0.1", PORT), Hook).serve_forever()
