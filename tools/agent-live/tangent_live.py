#!/usr/bin/env python3
"""Shows on an agent's Tangent page what it is thinking and doing right now.

Claude Code and Codex write a log of each session on the computer they run on. While somebody has
an agent's page open, this program reads the end of that agent's log and sends its latest thoughts
and steps to the server, which keeps them in memory only (server/src/agent_live.rs). The rest of the
time it waits for the server to say that a page was opened, and reads nothing.

    TANGENT_URL=https://tangent.example.com TANGENT_KEY_FILE=~/.config/tangent/key tangent_live.py

With --via COMMAND it hands each request to a program of yours instead: one JSON line in, one JSON
line out. Use that when the server or its key is on another machine:

    tangent_live.py --via "ssh myserver tangent-live-bridge"

Commands, their output and file contents are never sent. See docs/integrations/mcp.md.
"""
import argparse
import json
import mmap
import os
from pathlib import Path
import re
import select
import shlex
import subprocess
import sys
import time
import urllib.request

METHOD = 'tangent/live'
STEPS = 8
TEXT = 600
TAIL = 512 * 1024          # how much of the end of a log is read
RECENT = 30 * 60           # an agent that works wrote to its log this lately (seconds)
STUCK = 15 * 60            # a turn without a word for longer than this was probably cut off
LOOK = 1.0                 # how often a watched log is looked at
BEAT = 5.0                 # how often the server hears from us while a page is open
RESCAN = 20.0              # how often an agent whose log wasn't found is looked for again
ANSWER = 40                # the server answers after 25 seconds at most


def words(text, limit=TEXT):
    text = ' '.join(re.sub(r'\*\*', '', text or '').split())
    return text if len(text) <= limit else text[:limit - 1] + '…'


def names(paths):
    seen = list(dict.fromkeys(os.path.basename(p.rstrip('/\\')) for p in paths if p))
    return ', '.join(seen[:3]) + (f' and {len(seen) - 3} more' if len(seen) > 3 else '')


# ---- one tool call as a line ---------------------------------------------------------------------

def mcp(server, tool):
    return 'other', f"Used {server.replace('_', ' ')}: {tool.replace('_', ' ')}"


def claude_step(name, args):
    args = args if isinstance(args, dict) else {}
    path = args.get('file_path') or args.get('notebook_path')
    if name in ('Edit', 'Write', 'MultiEdit', 'NotebookEdit') and isinstance(path, str):
        return 'edit', 'Edited ' + names([path])
    if name == 'Read' and isinstance(path, str):
        return 'read', 'Read ' + names([path])
    if name == 'Bash':
        # The agent describes each command for the person who reads along. The command stays here.
        return 'run', words(args.get('description') if isinstance(args.get('description'), str) else '', 200) or 'Ran a command'
    if name in ('Grep', 'Glob', 'LS', 'ToolSearch'):
        return 'search', 'Searched the tools' if name == 'ToolSearch' else 'Searched the files'
    if name == 'WebSearch':
        return 'search', 'Searched the web'
    if name == 'WebFetch':
        return 'read', 'Read a web page'
    if name in ('Agent', 'Task'):
        what = words(args.get('description') if isinstance(args.get('description'), str) else '', 120)
        return 'other', 'Started a helper' + (f': {what}' if what else '')
    if name.startswith('mcp__') and name.count('__') >= 2:
        return mcp(*name[5:].split('__', 1))
    return 'other', 'Used ' + words(name, 60)


def codex_step(name, given):
    if name == 'apply_patch' or '*** Begin Patch' in given:
        files = re.findall(r'\*\*\* (?:Update|Add|Delete) File: ([^\n"\\]+)', given)
        return 'edit', 'Edited ' + (names(files) or 'files')
    if name.startswith('mcp__') and name.count('__') >= 2:
        return mcp(*name[5:].split('__', 1))
    if name in ('shell', 'shell_command', 'exec_command', 'local_shell_call', 'exec', 'write_stdin', 'unified_exec'):
        return 'run', 'Ran a command'
    if name == 'update_plan':
        return 'other', 'Updated its plan'
    if name == 'view_image':
        return 'read', 'Looked at an image'
    return 'other', 'Used ' + words(name.replace('_', ' '), 60)


# ---- the end of a log ----------------------------------------------------------------------------

def rows(path):
    """The last entries of a log. One cut off at either end is left out."""
    with open(path, 'rb') as f:
        size = f.seek(0, 2)
        f.seek(max(0, size - TAIL))
        data = f.read(TAIL)
    lines = data.split(b'\n')
    for line in lines[1:] if size > TAIL else lines:
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if isinstance(row, dict):
            yield row


def claude(entries):
    steps, working, branch = [], False, None
    for row in entries:
        message, at = row.get('message'), row.get('timestamp')
        branch = row.get('gitBranch') or branch
        if row.get('type') not in ('assistant', 'user') or not isinstance(message, dict) or not at:
            continue
        content = message.get('content')
        if row['type'] == 'user':
            # A person's words or a tool's answer: either way it is the agent's turn. What the
            # person wrote is never shown.
            text = content if isinstance(content, str) else ' '.join(b.get('text') or '' for b in content or [] if isinstance(b, dict))
            working = not row.get('isMeta') and '[Request interrupted by user' not in text or working and bool(row.get('isMeta'))
            continue
        for block in content if isinstance(content, list) else []:
            kind = block.get('type') if isinstance(block, dict) else None
            if kind == 'thinking' and words(block.get('thinking')):
                steps.append(('thought', words(block['thinking']), at))
            elif kind == 'text' and words(block.get('text')):
                steps.append(('message', words(block['text']), at))
            elif kind == 'tool_use':
                steps.append((*claude_step(str(block.get('name')), block.get('input')), at))
        working = message.get('stop_reason') not in ('end_turn', 'stop_sequence', 'refusal')
    return steps, working, branch


def codex(entries):
    steps, working, branch = [], False, None
    for row in entries:
        payload, at = row.get('payload'), row.get('timestamp')
        if not isinstance(payload, dict) or not at:
            continue
        kind = payload.get('type')
        if row.get('type') == 'session_meta':
            branch = (payload.get('git') or {}).get('branch') or branch
        elif row.get('type') == 'event_msg':
            if kind in ('task_started', 'turn_started'):
                working = True
            elif kind in ('task_complete', 'turn_complete', 'turn_aborted'):
                working = False
        elif row.get('type') == 'response_item':
            if kind == 'reasoning':
                text = words(' '.join(s.get('text') or '' for s in payload.get('summary') or [] if isinstance(s, dict)))
                if text:
                    steps.append(('thought', text, at))
            elif kind == 'message' and payload.get('role') == 'assistant':
                text = words(' '.join(c.get('text') or '' for c in payload.get('content') or [] if isinstance(c, dict)))
                if text:
                    steps.append(('message', text, at))
            elif kind in ('function_call', 'custom_tool_call', 'local_shell_call'):
                given = payload.get('arguments') or payload.get('input') or ''
                steps.append((*codex_step(str(payload.get('name') or kind), given if isinstance(given, str) else ''), at))
            if kind != 'message':
                working = True
    return steps, working, branch


# ---- which log is whose --------------------------------------------------------------------------

def logs(home):
    """Every session log, with how its entries are read."""
    for folder, read in ((home / '.claude/projects', claude), (home / '.codex/sessions', codex)):
        for path in folder.glob('**/*.jsonl'):
            yield path, read


def introduced(data, agent, start):
    """Whether this session is the one that introduced itself as `agent`: the answer to its own
    introduction names the id. Other sessions can mention the id too."""
    at = data.find(agent, start)
    while at >= 0:
        begin, end = data.rfind(b'\n', 0, at) + 1, data.find(b'\n', at)
        line = data[begin:end if end >= 0 else len(data)]
        for call in re.findall(rb'"(?:tool_use_id|call_id)":\s*"([^"]+)"', line):
            asked = data.find(call)
            while 0 <= asked < begin:
                first, last = data.rfind(b'\n', 0, asked) + 1, data.find(b'\n', asked)
                if asks(data[first:last]):
                    return True
                asked = data.find(call, last)
        at = data.find(agent, end) if end >= 0 else -1
    return False


def asks(line):
    """An entry that introduces the agent over MCP."""
    try:
        row = json.loads(line)
    except ValueError:
        return False
    message, payload = row.get('message') or {}, row.get('payload') or {}
    calls = [b for b in message.get('content') or [] if isinstance(b, dict) and b.get('type') == 'tool_use'] if isinstance(message, dict) else []
    if payload.get('type') in ('function_call', 'custom_tool_call'):
        calls.append(payload)
    return any(str(call.get('name')).endswith('introduce_yourself') for call in calls)


class Finder:
    def __init__(self, home):
        self.home, self.found, self.read_to, self.tried = home, {}, {}, {}

    def find(self, agent, now):
        if agent in self.found and self.found[agent][0].exists():
            return self.found[agent]
        if now - self.tried.get(agent, -RESCAN) < RESCAN:
            return None
        self.tried[agent] = now
        fresh = []
        for path, read in logs(self.home):
            try:
                stat = path.stat()
            except OSError:
                continue
            if time.time() - stat.st_mtime < RECENT and stat.st_size:
                fresh.append((stat.st_mtime, stat.st_size, path, read))
        for _, size, path, read in sorted(fresh, key=lambda f: -f[0]):
            # What was searched before is not searched again. The answer can still be on its way.
            start = self.read_to.get((agent, path), 0)
            if size <= start:
                continue
            try:
                with open(path, 'rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
                    hit = introduced(data, agent.encode(), start)
            except (OSError, ValueError):
                continue
            self.read_to[(agent, path)] = max(0, size - 65536)
            if hit:
                self.found[agent] = (path, read)
                return self.found[agent]
        return None


def report(agent, path, read):
    steps, working, branch = read(rows(path))
    working = working and time.time() - path.stat().st_mtime < STUCK
    out = {'agent': agent, 'working': working, 'steps': [{'kind': k, 'text': t, 'at': at} for k, t, at in steps[-STEPS:]]}
    if branch and branch != 'HEAD':
        out['branch'] = branch
    return out


# ---- the server ----------------------------------------------------------------------------------

class Direct:
    def __init__(self, url, key):
        self.url, self.key = url.rstrip('/') + '/mcp', key

    def ask(self, params):
        body = json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': METHOD, 'params': params}).encode()
        request = urllib.request.Request(self.url, body, {'Authorization': 'Bearer ' + self.key, 'Content-Type': 'application/json',
                                                          'Accept': 'application/json, text/event-stream'})
        with urllib.request.urlopen(request, timeout=ANSWER) as r:
            return json.load(r)

    def close(self):
        pass


class Via:
    """A command that passes requests on: `params` as a line in, the server's answer as a line out."""

    def __init__(self, command):
        self.command, self.process = shlex.split(command), None

    def ask(self, params):
        if self.process is None or self.process.poll() is not None:
            self.process = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
        self.process.stdin.write(json.dumps(params).encode() + b'\n')
        answer, until = b'', time.monotonic() + ANSWER
        while not answer.endswith(b'\n'):
            ready, _, _ = select.select([self.process.stdout], [], [], max(0, until - time.monotonic()))
            chunk = os.read(self.process.stdout.fileno(), 65536) if ready else b''
            if not chunk:
                raise OSError('no answer')
            answer += chunk
        return json.loads(answer)

    def close(self):
        if self.process:
            self.process.kill()
            self.process.wait()
            self.process = None


def run(server, home):
    finder, watched, failures = Finder(home), [], 0
    sent, sent_at = None, 0.0
    while True:
        now = time.monotonic()
        reports = []
        for agent in watched:
            try:
                log = finder.find(agent, now)
                if log:
                    reports.append(report(agent, *log))
            except OSError:
                pass  # The log was moved or removed just now.
        if reports and reports == sent and now - sent_at < BEAT:
            time.sleep(LOOK)
            continue
        try:
            # Without reports the server waits until somebody opens or closes a page.
            answer = server.ask({'reports': reports} if reports else {'watched': watched})
            if 'result' not in answer:
                raise ValueError((answer.get('error') or {}).get('message') or 'refused')
        except (OSError, ValueError) as e:
            failures += 1
            if failures in (1, 10):
                print(f'tangent-live: {e}. Trying again.', file=sys.stderr, flush=True)
            server.close()
            sent = None
            time.sleep(min(60, 2 ** min(failures, 6)))
            continue
        failures = 0
        sent, sent_at = reports or None, time.monotonic()
        watched = [a for a in answer['result'].get('watched') or [] if isinstance(a, str) and re.fullmatch(r'[\w-]{8,64}', a)]
        if reports:
            time.sleep(LOOK)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--via', metavar='COMMAND', help='pass requests to this command instead of to TANGENT_URL')
    p.add_argument('--check', metavar='AGENT', help='print what would be sent for this agent now, send nothing, and stop')
    args = p.parse_args()
    home = Path.home()
    if args.check:
        log = Finder(home).find(args.check, time.monotonic())
        if not log:
            sys.exit('No log written in the last half hour is by this agent.')
        print(json.dumps(report(args.check, *log), indent=1, ensure_ascii=False))
        return
    if args.via:
        server = Via(args.via)
    else:
        url, key = os.getenv('TANGENT_URL'), os.getenv('TANGENT_KEY_FILE')
        if not url or not key:
            sys.exit('Set TANGENT_URL and TANGENT_KEY_FILE, or use --via.')
        server = Direct(url, Path(key).expanduser().read_text().strip())
    try:
        run(server, home)
    except KeyboardInterrupt:
        server.close()


if __name__ == '__main__':
    main()
