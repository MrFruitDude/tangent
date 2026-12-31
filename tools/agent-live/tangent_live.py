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

With --t3 NAME it also tells every half minute which T3 Code threads of this computer are at work
and what they are called, so the board of agents is right about agents that say nothing. NAME is
what this computer is called there. It reads T3 Code's own record and changes nothing in it.
While somebody has that board open, it also sends one line for each of them: its newest thought, or
a step worth reading. For T3 Code's threads thoughts and steps come from that record, for every
kind of agent, and from the logs for all others.

Commands, their output and file contents are never sent. See docs/integrations/mcp.md.
"""
import argparse
import datetime
import json
import mmap
import os
from pathlib import Path
import re
import select
import shlex
import sqlite3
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
GLANCE = 2.0               # how often threads are looked at for the board
BEAT = 5.0                 # how often the server hears from us while a page is open
RESCAN = 20.0              # how often an agent whose log wasn't found is looked for again
ANSWER = 40                # the server answers after 25 seconds at most
MOST = 50                  # reports the server takes at once
TELL = 30.0                # how often the server hears which threads are at work
LIVE = ('running', 'waiting', 'starting', 'preparing')
PROGRAMS = {'claudeAgent': 'Claude Code', 'codex': 'Codex'}


def words(text, limit=TEXT):
    text = ' '.join(re.sub(r'\*\*', '', text or '').split())
    return text if len(text) <= limit else text[:limit - 1] + '…'


def gist(text, limit=160):
    """A thought in a sentence: its heading, or how it begins."""
    lines = [l.strip() for l in (text or '').split('\n') if l.strip() and not l.strip().startswith('```')]
    if not lines:
        return ''
    head = re.fullmatch(r'(?:#+\s+(.+)|\*\*(.+?)\*\*:?)', lines[0])
    if head:
        return words(head[1] or head[2], limit)
    flat = ' '.join(lines)
    flat = re.sub(r'!?\[([^\]]*)\]\([^)]*\)', r'\1', flat).replace('`', '')
    flat = words(re.sub(r'^(?:[-*>#]+|\d+\.)\s+', '', flat), 10_000)
    if lines[0].endswith(':') and len(lines[0]) >= 24:
        flat = flat[:flat.index(':', 20)]  # what follows is a list
    # A short start such as "Good." says little alone.
    ends = [m.end() for m in re.finditer(r'(?<!e\.g)(?<!i\.e)[.!?](?=\s|$)', flat)]
    cut = next((e for e in ends if e >= 24), len(flat))
    flat = flat[:cut].strip()
    return flat if len(flat) <= limit else flat[:limit - 1].rsplit(' ', 1)[0].rstrip(' ,;:') + '…'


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


# ---- T3 Code's threads ---------------------------------------------------------------------------

def seconds(iso):
    return datetime.datetime.fromisoformat(iso.replace('Z', '+00:00')).timestamp() if iso else None


def threads(path=None):
    """Every T3 Code thread at work here: a turn is going, or it waits for work it started.

    `state` is working, waiting (for a job or another thread it started) or asks (its person). A
    thread that only watches a pull request isn't at work: nothing runs until T3 Code wakes it."""
    path = Path(path or Path.home() / '.t3/userdata/statev2.sqlite')
    if not path.exists():
        return []
    c = sqlite3.connect(f'file:{path}?mode=ro', uri=True, timeout=5)
    try:
        turns = {t for t, in c.execute(f"SELECT DISTINCT thread_id FROM orchestration_v2_projection_runs WHERE status IN ({','.join('?' * len(LIVE))})", LIVE)}
        jobs = {t: json.loads(j) for t, j in c.execute(
            "SELECT t.thread_id, json_extract(p.payload_json, '$.pendingBackgroundTasks') FROM orchestration_v2_projection_threads t "
            'JOIN orchestration_v2_projection_provider_threads p ON p.provider_thread_id = t.active_provider_thread_id '
            "WHERE t.deleted_at IS NULL AND json_array_length(p.payload_json, '$.pendingBackgroundTasks') > 0")}
        asked = {t for t, in c.execute("SELECT thread_id FROM orchestration_v2_projection_runtime_requests WHERE status = 'pending' AND resolved_at IS NULL")}
        # A job that only its person can end, such as a sign-in.
        asked |= {t for t, js in jobs.items() if t not in turns and any(j.get('needsUserAction') for j in js)}
        busy = turns | set(jobs)
        # Whoever started one of them and still waits for its result, up to the first of them.
        # One that a person went on with later is nobody's any more.
        parents, new = set(), busy
        while new:
            marks = ','.join('?' * len(new))
            new = {p for p, in c.execute(f"SELECT DISTINCT thread_id FROM orchestration_v2_projection_subagents WHERE completed_at IS NULL AND child_thread_id IN ({marks})", tuple(new))} - busy - parents
            parents |= new
        out = []
        for t in sorted(busy | parents, key=lambda t: (t not in turns, t)):
            row = c.execute('SELECT title, payload_json, created_at, updated_at FROM orchestration_v2_projection_threads WHERE thread_id = ? AND deleted_at IS NULL AND archived_at IS NULL', (t,)).fetchone()
            if not row:
                continue
            data = json.loads(row[1])
            if data.get('settledAt') and t not in turns:
                continue  # Put away. A command it left behind can stay on its list for good.
            # One piece of work: until someone writes after a pause of an hour or more. A job that
            # took longer and then woke the thread belongs to the same work.
            began, last = None, None
            for start, end, woken in c.execute(
                    "SELECT coalesce(json_extract(r.payload_json, '$.startedAt'), r.requested_at), r.completed_at, coalesce(json_extract(m.payload_json, '$.creationSource') IN ('provider', 'server') "
                    "AND json_extract(m.payload_json, '$.createdBy') = 'agent', 0) FROM orchestration_v2_projection_runs r "
                    "LEFT JOIN orchestration_v2_projection_messages m ON m.message_id = json_extract(r.payload_json, '$.userMessageId') "
                    "WHERE r.thread_id = ? AND r.status NOT IN ('queued', 'rolled_back') ORDER BY r.ordinal", (t,)):
                if last is None or not woken and seconds(start) - seconds(last) > 3600:
                    began = start
                last = end or last
            out.append({'session': t, 'branch': data.get('branch'), 'title': row[0], 'state': 'asks' if t in asked else 'working' if t in turns else 'waiting', 'since': began or row[2], 'created': row[2],
                        'quiet_since': None if t in turns else last or row[3], 'jobs': [words(str(j.get('description') or ''), 90) for j in jobs.get(t, [])][:3],
                        # A provider's own helper has no session to introduce: its parent speaks for it.
                        'helper': t.startswith('thread:subagent:'), 'parent': (data.get('lineage') or {}).get('parentThreadId'), 'by': data.get('providerInstanceId') or ''})
        return out
    finally:
        c.close()


# Only these fields are read. Never what a person wrote, a command, its output or a file's text.
ITEMS = '''SELECT type, updated_at, status, CASE WHEN type IN ('reasoning', 'assistant_message') THEN json_extract(payload_json, '$.text')
  WHEN type = 'command_execution' THEN json_extract(payload_json, '$.description') WHEN type = 'file_change' THEN json_extract(payload_json, '$.fileName')
  WHEN type = 'subagent' THEN json_extract(payload_json, '$.title') WHEN type = 'dynamic_tool' THEN json_extract(payload_json, '$.toolName') END,
  CASE WHEN type = 'dynamic_tool' THEN json_extract(payload_json, '$.input.file_path') END
  FROM orchestration_v2_projection_turn_items WHERE run_id = (SELECT run_id FROM orchestration_v2_projection_runs
    WHERE thread_id = ? AND status NOT IN ('queued', 'rolled_back') ORDER BY ordinal DESC LIMIT 1) ORDER BY ordinal DESC LIMIT 40'''


def step(kind, text, path):
    """One entry of T3 Code's record as (kind, text, whether it is worth a line on a card)."""
    text = text if isinstance(text, str) else ''
    if kind in ('reasoning', 'assistant_message'):
        return ('thought' if kind == 'reasoning' else 'message', text, True) if text.strip() else None
    if kind == 'command_execution':
        return 'run', words(text, 200) or 'Ran a command', bool(text.strip())
    if kind == 'file_change':
        return ('edit', 'Edited ' + names([text]), True) if text else ('edit', 'Edited files', False)
    if kind == 'subagent':
        return 'other', 'Started a helper' + (f': {words(text, 120)}' if text.strip() else ''), bool(text.strip())
    if kind == 'web_search':
        return 'search', 'Searched the web', False
    if kind == 'dynamic_tool' and text:
        # Claude Code says mcp__server__tool, Codex server.tool.
        made = re.fullmatch(r'([\w-]+)\.([\w-]+)', text)
        return (*(mcp(*made.groups()) if made else claude_step(text, {'file_path': path})), False)
    return None


def recent(c, thread):
    """The latest thoughts and steps, the newest last, and the line for a card.

    Only of the turn that is going, or went last: what was thought before it is over."""
    steps, line = [], None
    for kind, at, status, text, path in c.execute(ITEMS, (thread,)):
        made = step(kind, text, path)
        if not made or not at:
            continue
        kind, text, plain = made
        if line is None and plain:
            short = gist(text) if kind in ('thought', 'message') else words(text, 160)
            # Still being written, and not one sentence yet: the one before stays.
            if short and not (kind in ('thought', 'message') and status == 'running' and not re.search(r'[.!?](\s|$)|\*\*\s*$', text)):
                line = {'kind': kind, 'text': short, 'at': at}
        if len(steps) < STEPS:
            steps.append({'kind': kind, 'text': words(text), 'at': at})
        if line and len(steps) == STEPS:
            break
    return steps[::-1], line


class Threads:
    """What to tell about them: those at work, and once more each that stopped."""

    def __init__(self, machine, path=None):
        self.machine, self.path, self.at = machine, path, None
        self.told, self.telling = {}, {}  # what the server knows, and what it is being told
        self.branches, self.ids = {}, {}  # by thread: its branch, and who the server says it is

    def due(self, now):
        if self.at is not None and now - self.at < TELL:
            return []
        self.at = now
        try:
            found = [t for t in threads(self.path) if not t['helper'] and len(t['session']) <= 200]
        except (OSError, ValueError, sqlite3.Error):
            return []  # T3 Code is writing or was updated: the next round tells.
        reports, self.branches = {}, {t['session']: t['branch'] for t in found}
        for t in found[:40]:
            reports[t['session']] = {
                'session': t['session'], 'machine': self.machine,
                'harness': PROGRAMS.get(t['by'], t['by']) or 'T3 Code', 'working': t['state'] != 'asks', 'waits': t['state'] == 'waiting', 'asks': t['state'] == 'asks', 'doing': t['title'], 'since': t['since']}
        ended = [dict(r, working=False, waits=False, asks=False) for s, r in self.told.items() if s not in reports]
        self.telling = reports
        return ended[:10] + list(reports.values())

    def looks(self, watched, board):
        """The newest of the threads somebody looks at: all steps for an open page, a line for the board."""
        found = {}
        if not (watched or board) or not self.ids:
            return found
        try:
            c = sqlite3.connect(f'file:{self.path or Path.home() / ".t3/userdata/statev2.sqlite"}?mode=ro', uri=True, timeout=1)
        except sqlite3.Error:
            return found
        try:
            for session, agent in self.ids.items():
                told = self.told.get(session)
                if not told or agent not in watched and not (board and told['working']):
                    continue
                branch = self.branches.get(session)
                steps, line = recent(c, session)
                found[agent] = out = {'agent': agent, 'working': told['working'] and not told['waits']}
                if agent in watched:
                    out['steps'] = steps
                    if branch and branch != 'HEAD':
                        out['branch'] = branch
                if board:
                    out['now'] = line
        except (ValueError, sqlite3.Error):
            pass  # The record is being changed: the next look tells.
        finally:
            c.close()
        return found

    def heard(self, yes, known=None):
        """Whether the server got it. If not, it is told again, also who stopped."""
        if yes:
            self.told = self.telling
            self.ids = {s: a for s, a in (known or {}).items() if s in self.told and isinstance(a, str)}
        else:
            self.at, self.ids = None, {}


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


def run(server, home, own=None):
    finder, watched, board, failures = Finder(home), [], False, 0
    sent, sent_at = None, 0.0
    while True:
        now = time.monotonic()
        seen = own.looks(watched, board) if own else {}
        reports = list(seen.values())
        for agent in watched:
            if agent in seen:
                continue
            try:
                log = finder.find(agent, now)
                if log:
                    reports.append(report(agent, *log))
            except OSError:
                pass  # The log was moved or removed just now.
        at_work = own.due(now) if own else []
        pause = LOOK if watched else GLANCE
        if (reports or board) and reports == sent and now - sent_at < BEAT and not at_work:
            time.sleep(pause)
            continue
        try:
            # Without reports the server waits until somebody opens or closes a page.
            reports = reports[:MOST]
            told = at_work[:MOST - len(reports)] + reports
            # An open board is asked about again and again, so that it is heard when it closes.
            answer = server.ask({'reports': told} if told else {} if board else {'watched': watched, 'board': board})
            if 'result' not in answer:
                raise ValueError((answer.get('error') or {}).get('message') or 'refused')
        except (OSError, ValueError) as e:
            failures += 1
            if failures in (1, 10):
                print(f'tangent-live: {e}. Trying again.', file=sys.stderr, flush=True)
            server.close()
            sent = None
            if own:
                own.heard(False)
            time.sleep(min(60, 2 ** min(failures, 6)))
            continue
        failures = 0
        if at_work:
            own.heard(True, answer['result'].get('known'))
        sent, sent_at = reports, time.monotonic()
        watched = [a for a in answer['result'].get('watched') or [] if isinstance(a, str) and re.fullmatch(r'[\w-]{8,64}', a)]
        was, board = board, own is not None and answer['result'].get('board') is True
        if (reports or board) and was == board:
            time.sleep(pause)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--via', metavar='COMMAND', help='pass requests to this command instead of to TANGENT_URL')
    p.add_argument('--t3', metavar='NAME', help='also tell which T3 Code threads of this computer, called NAME, are at work')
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
        run(server, home, Threads(args.t3) if args.t3 else None)
    except KeyboardInterrupt:
        server.close()


if __name__ == '__main__':
    main()
