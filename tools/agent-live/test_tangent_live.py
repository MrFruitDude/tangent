"""Run with: python3 tools/agent-live/test_tangent_live.py"""
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).parent))
import tangent_live as live

AGENT = '0eaf6fd8-3503-4d0f-8789-1a4b24033207'
AT = '2026-12-29T10:00:00.000Z'


def said(*blocks, stop=None):
    return {'type': 'assistant', 'timestamp': AT, 'gitBranch': 'feature/x', 'message': {'role': 'assistant', 'content': list(blocks), 'stop_reason': stop}}


def tool(name, id='t1', /, **given):
    return {'type': 'tool_use', 'id': id, 'name': name, 'input': given}


def result(text, id='t1'):
    return {'type': 'user', 'timestamp': AT, 'message': {'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': id, 'content': text}]}}


def item(**payload):
    return {'type': 'response_item', 'timestamp': AT, 'payload': payload}


class Reading(unittest.TestCase):
    def test_claude(self):
        steps, working, branch = live.claude([
            {'type': 'user', 'timestamp': AT, 'message': {'role': 'user', 'content': 'My private request'}},
            said({'type': 'thinking', 'thinking': '**Two edits**\narrive at once'}, tool('Edit', file_path='/Users/me/secret-project/Sync.swift', new_string='body')),
            result('The file has been updated: body'),
            said(tool('Bash', command='curl -H "Authorization: abc" x', description='Run the sync tests'), stop='tool_use'),
        ])
        self.assertEqual([s[:2] for s in steps], [('thought', 'Two edits arrive at once'), ('edit', 'Edited Sync.swift'), ('run', 'Run the sync tests')])
        self.assertEqual((working, branch), (True, 'feature/x'))
        everything = json.dumps(steps)
        for private in ('My private request', 'secret-project', 'body', 'curl', 'abc'):
            self.assertNotIn(private, everything)

    def test_claude_stops(self):
        done = [said({'type': 'text', 'text': 'Done.'}, stop='end_turn')]
        self.assertFalse(live.claude(done)[1])
        again = {'type': 'user', 'timestamp': AT, 'message': {'role': 'user', 'content': 'And the tests?'}}
        self.assertTrue(live.claude(done + [again])[1])
        stopped = {'type': 'user', 'timestamp': AT, 'message': {'role': 'user', 'content': [{'type': 'text', 'text': '[Request interrupted by user]'}]}}
        self.assertFalse(live.claude(done + [again, stopped])[1])

    def test_codex(self):
        steps, working, branch = live.codex([
            {'type': 'session_meta', 'timestamp': AT, 'payload': {'git': {'branch': 'main'}}},
            {'type': 'event_msg', 'timestamp': AT, 'payload': {'type': 'task_started'}},
            item(type='reasoning', summary=[{'type': 'summary_text', 'text': '**Checking the cursor**'}], encrypted_content='x'),
            item(type='function_call', name='exec_command', arguments='{"cmd":"cat ~/.ssh/id"}', call_id='c1'),
            item(type='custom_tool_call', name='apply_patch', input='*** Begin Patch\n*** Update File: src/private/store.rs\n+x', call_id='c2'),
            item(type='message', role='user', content=[{'type': 'input_text', 'text': 'My request'}]),
        ])
        self.assertEqual([s[:2] for s in steps], [('thought', 'Checking the cursor'), ('run', 'Ran a command'), ('edit', 'Edited store.rs')])
        self.assertEqual((working, branch), (True, 'main'))
        self.assertFalse(live.codex([{'type': 'event_msg', 'timestamp': AT, 'payload': {'type': 'task_complete'}}])[1])

    def test_other_tools(self):
        self.assertEqual(live.claude_step('mcp__tangent__create_issue', {}), ('other', 'Used tangent: create issue'))
        self.assertEqual(live.claude_step('Bash', {'command': 'rm x'}), ('run', 'Ran a command'))
        self.assertEqual(live.claude_step('Edit', None), ('other', 'Used Edit'))


class Finding(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.home = Path(self.dir.name)

    def log(self, name, entries, folder='.claude/projects/p', age=0):
        path = self.home / folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(''.join(json.dumps(e) + '\n' for e in entries))
        os.utime(path, (time.time() - age,) * 2)
        return path

    def test_the_session_that_introduced_itself(self):
        # Newer, and it mentions the id, but only read about it.
        self.log('reader.jsonl', [said(tool('Bash', command='cat board.txt')), result('Agent id ' + AGENT)])
        own = self.log('own.jsonl', [said(tool('mcp__tangent__introduce_yourself', name='Harbor')), result('{"agent":"' + AGENT + '"}')], age=60)
        self.assertEqual(live.Finder(self.home).find(AGENT, 0), (own, live.claude))

    def test_a_session_of_the_other_program(self):
        own = self.log('rollout-1.jsonl', [
            item(type='function_call', name='mcp__tangent__introduce_yourself', arguments='{"name":"Harbor"}', call_id='c1'),
            item(type='function_call_output', call_id='c1', output='You post as Harbor. Agent id ' + AGENT)], folder='.codex/sessions/2026/12/29')
        self.assertEqual(live.Finder(self.home).find(AGENT, 0), (own, live.codex))

    def test_an_introduction_that_comes_later(self):
        path = self.log('own.jsonl', [said({'type': 'text', 'text': 'Hello'})])
        finder = live.Finder(self.home)
        self.assertIsNone(finder.find(AGENT, 0))
        with open(path, 'a') as f:
            for e in (said(tool('introduce_yourself', name='Harbor')), result(AGENT)):
                f.write(json.dumps(e) + '\n')
        self.assertIsNone(finder.find(AGENT, 1), 'not looked for again at once')
        self.assertEqual(finder.find(AGENT, live.RESCAN + 1), (path, live.claude))

    def test_old_logs_are_left_alone(self):
        self.log('own.jsonl', [said(tool('introduce_yourself')), result(AGENT)], age=live.RECENT + 60)
        self.assertIsNone(live.Finder(self.home).find(AGENT, 0))


class AtWork(unittest.TestCase):
    """What T3 Code's own record says about its threads."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / 't3.sqlite'
        self.db = sqlite3.connect(self.path)
        self.addCleanup(self.db.close)
        self.db.executescript("""CREATE TABLE orchestration_v2_projection_threads(thread_id,title,payload_json,created_at,updated_at,archived_at,deleted_at,active_provider_thread_id);
          CREATE TABLE orchestration_v2_projection_runs(thread_id,ordinal,status,requested_at,completed_at,payload_json,run_id);
          CREATE TABLE orchestration_v2_projection_turn_items(run_id,ordinal,type,status,updated_at,payload_json);
          CREATE TABLE orchestration_v2_projection_provider_threads(provider_thread_id,payload_json);
          CREATE TABLE orchestration_v2_projection_messages(message_id,payload_json);
          INSERT INTO orchestration_v2_projection_messages VALUES('job','{"createdBy":"agent","creationSource":"provider"}'),('person','{"createdBy":"user","creationSource":"web"}');
          CREATE TABLE orchestration_v2_projection_subagents(thread_id,child_thread_id,completed_at);
          CREATE TABLE orchestration_v2_projection_runtime_requests(thread_id,status,resolved_at);""")

    @staticmethod
    def at(minute):
        return '2026-12-30T%02d:%02d:00.000Z' % (10 + minute // 60, minute % 60)

    def thread(self, name, *runs, line=None, jobs=(), deleted=None, handed_in=None, settled=None):
        self.db.execute('INSERT INTO orchestration_v2_projection_threads VALUES(?,?,?,?,?,NULL,?,?)',
                        (name, name.title(), json.dumps({'lineage': line or {}, 'providerInstanceId': 'claudeAgent', 'settledAt': settled}), self.at(0), self.at(280), deleted, 'p-' + name))
        self.db.execute('INSERT INTO orchestration_v2_projection_provider_threads VALUES(?,?)', ('p-' + name, json.dumps({'pendingBackgroundTasks': [j if isinstance(j, dict) else {'description': j} for j in jobs]})))
        if line:
            self.db.execute('INSERT INTO orchestration_v2_projection_subagents VALUES(?,?,?)', (line['parentThreadId'], name, handed_in))
        for n, (status, start, end, *by) in enumerate(runs):
            self.db.execute('INSERT INTO orchestration_v2_projection_runs VALUES(?,?,?,?,?,?,?)', (name, n, status, self.at(start), end and self.at(end), json.dumps({'startedAt': self.at(start), 'userMessageId': by[0] if by else 'person'}), f'{name}-{n}'))
        self.db.commit()

    def test_what_counts_as_at_work(self):
        self.thread('busy', ('completed', 0, 10), ('completed', 120, 130), ('running', 240, None, 'job'))
        self.thread('job', ('completed', 100, 120), jobs=['Build it'])
        self.thread('child', ('running', 250, None), line={'relationshipToParent': 'subagent', 'parentThreadId': 'boss'})
        self.thread('boss', ('completed', 50, 60), line={'relationshipToParent': 'subagent', 'parentThreadId': 'top'})
        self.thread('top', ('completed', 40, 45))
        # Its person went on with it after it had handed in its result: the other one waits for nothing.
        self.thread('taken', ('running', 250, None), line={'relationshipToParent': 'subagent', 'parentThreadId': 'free'}, handed_in=self.at(200))
        self.thread('free', ('completed', 50, 60))
        self.thread('asks', ('waiting', 290, None))
        self.db.execute("INSERT INTO orchestration_v2_projection_runtime_requests VALUES('asks','pending',NULL)")
        self.thread('sign-in', ('completed', 200, 210), jobs=[{'description': 'Sign in', 'needsUserAction': True}])
        self.thread('put away', ('failed', 0, 5), jobs=['Look for a file'], settled=self.at(200))
        self.thread('settled and back', ('completed', 0, 5), ('running', 250, None), settled=self.at(200))
        self.thread('over', ('completed', 0, 5))
        self.thread('gone', ('running', 0, None), deleted=self.at(1))
        got = {t['session']: t for t in live.threads(self.path)}
        self.assertEqual({s: t['state'] for s, t in got.items()}, {'busy': 'working', 'job': 'waiting', 'child': 'working', 'boss': 'waiting', 'top': 'waiting', 'taken': 'working', 'asks': 'asks', 'sign-in': 'asks', 'settled and back': 'working'})
        self.assertEqual(got['busy']['since'], self.at(120), 'since someone wrote after a long pause. A job that took long is part of the work')
        self.assertEqual((got['job']['jobs'], got['job']['quiet_since'], got['child']['parent']), (['Build it'], self.at(120), 'boss'))
        self.assertEqual(live.threads(self.path.parent / 'none.sqlite'), [])

    def test_what_is_told(self):
        self.thread('busy', ('running', 10, None))
        self.thread('thread:subagent:1', ('running', 10, None), line={'relationshipToParent': 'subagent', 'parentThreadId': 'busy'})
        self.thread('x' * 201, ('running', 10, None))
        own = live.Threads('mini', self.path)
        told = own.due(0)
        self.assertEqual([(r['session'], r['working'], r['asks'], r['doing'], r['since'], r['harness']) for r in told], [('busy', True, False, 'Busy', self.at(10), 'Claude Code')])
        self.assertEqual((told[0]['machine'], 'name' in told[0]), ('mini', False), 'the server names it')
        own.heard(True)
        self.assertEqual(own.due(10), [], 'not more often than every half minute')
        self.db.execute("UPDATE orchestration_v2_projection_runs SET status = 'completed'")
        self.db.commit()
        self.assertEqual([(r['session'], r['working']) for r in own.due(40)], [('busy', False)])
        own.heard(False)
        self.assertEqual([(r['session'], r['working']) for r in own.due(42)], [('busy', False)], 'the server did not hear it, so it is told again')
        own.heard(True)
        self.assertEqual(own.due(80), [])


    def items(self, run, *rows):
        self.db.executemany('INSERT INTO orchestration_v2_projection_turn_items VALUES(?,?,?,?,?,?)',
                            [(run, n, kind, more.pop('status', 'completed'), self.at(n), json.dumps(more)) for n, (kind, more) in enumerate(rows)])
        self.db.commit()

    def test_the_newest_thought_or_step_and_nothing_private(self):
        self.thread('busy', ('completed', 0, 5), ('running', 10, None))
        self.items('busy-0', ('reasoning', {'text': 'What the turn before was about.'}))
        self.items('busy-1', ('user_message', {'text': 'PRIVATE words of a person'}), ('reasoning', {'text': 'Two edits arrive at once. So the second one is lost.'}),
                   ('command_execution', {'input': 'cat PRIVATE', 'output': 'PRIVATE', 'title': 'cat PRIVATE', 'description': 'Run the sync tests'}),
                   ('command_execution', {'input': 'cat PRIVATE', 'output': 'PRIVATE'}), ('file_change', {'fileName': '/Users/ada/PRIVATE/Sync.swift', 'diffStr': 'PRIVATE'}),
                   ('dynamic_tool', {'toolName': 'Read', 'input': {'file_path': '/Users/ada/PRIVATE/a.md'}, 'output': 'PRIVATE'}), ('dynamic_tool', {'toolName': 'tangent.get_issue', 'input': {'q': 'PRIVATE'}}),
                   ('web_search', {'patterns': ['PRIVATE']}), ('subagent', {'title': 'Check the tests', 'prompt': 'PRIVATE', 'result': 'PRIVATE'}), ('notification', {'summary': 'PRIVATE'}), ('checkpoint', {}))
        steps, line = live.recent(self.db, 'busy')
        self.assertEqual([(s['kind'], s['text']) for s in steps], [
            ('thought', 'Two edits arrive at once. So the second one is lost.'), ('run', 'Run the sync tests'), ('run', 'Ran a command'), ('edit', 'Edited Sync.swift'), ('read', 'Read a.md'),
            ('other', 'Used tangent: get issue'), ('search', 'Searched the web'), ('other', 'Started a helper: Check the tests')])
        self.assertEqual(line, {'kind': 'other', 'text': 'Started a helper: Check the tests', 'at': self.at(8)})
        self.assertNotIn('PRIVATE', json.dumps([steps, line]))
        # What says nothing alone doesn't push out what does. A thought just begun waits for its first sentence.
        self.thread('codex', ('running', 10, None))
        self.items('codex-0', ('reasoning', {'text': '**Reviewing the sync code**\n\nIt is long.'}), ('command_execution', {'input': 'ls'}), ('reasoning', {'text': 'Now I thi', 'status': 'running'}))
        self.assertEqual(live.recent(self.db, 'codex')[1]['text'], 'Reviewing the sync code')

    def test_a_thought_in_a_sentence(self):
        for text, want in [('**Checking the lock**', 'Checking the lock'), ('## Plan\n- one', 'Plan'), ('Good. The lock is held by the old server. I wait.', 'Good. The lock is held by the old server.'),
                           ('Some tools, e.g. the log reader, stay. Others go.', 'Some tools, e.g. the log reader, stay.'), ('Three things are left to do here:\n- a\n- b', 'Three things are left to do here'),
                           ('See [the page](https://example.com/x) and `run.py` first. Then', 'See the page and run.py first.'), ('```\ncode\n```', 'code'), ('  \n', ''), (None, '')]:
            self.assertEqual(live.gist(text), want)
        long = live.gist('word ' * 100)
        self.assertTrue(150 < len(long) <= 160 and long.endswith('word…'), long)

    def test_lines_are_read_only_for_who_looks(self):
        self.thread('busy', ('running', 10, None))
        self.thread('asks', ('waiting', 10, None))
        self.db.execute("INSERT INTO orchestration_v2_projection_runtime_requests VALUES('asks','pending',NULL)")
        for name in ('busy', 'asks'):
            self.items(name + '-0', ('reasoning', {'text': 'Two edits arrive at once.'}))
        own = live.Threads('mini', self.path)
        own.due(0)
        self.assertEqual(own.looks(['a1'], True), {}, 'the server has not said yet who is who')
        own.heard(True, {'busy': 'a1', 'asks': 'a2', 'other': 'a3'})
        self.assertEqual(own.looks([], False), {})
        board = own.looks([], True)
        self.assertEqual((list(board), board['a1']['now']['text'], 'steps' in board['a1']), (['a1'], 'Two edits arrive at once.', False), 'who asks its person has a question, not a thought')
        page = own.looks(['a1'], False)['a1']
        self.assertEqual((len(page['steps']), 'now' in page), (1, False))
        own.heard(True)
        self.assertEqual(own.looks(['a1'], True), {}, 'a server from before knows no threads: the logs are read')


class Looking(unittest.TestCase):
    def test_the_board_is_asked_about_until_it_closes(self):
        asked, answers = [], [{'watched': [], 'board': True}, {'watched': [], 'board': True}, {'watched': [], 'board': False}]

        class Server:
            def ask(self, params):
                asked.append(params)
                if not answers:
                    raise KeyboardInterrupt
                return {'result': answers.pop(0)}

        class Own:
            def looks(self, watched, board): return {}
            def due(self, now): return []

        clock = [0.0]
        was = live.time.monotonic, live.time.sleep
        live.time.monotonic, live.time.sleep = lambda: clock[0], lambda s: clock.__setitem__(0, clock[0] + s)
        try:
            with self.assertRaises(KeyboardInterrupt):
                live.run(Server(), Path('/nowhere'), Own())
        finally:
            live.time.monotonic, live.time.sleep = was
        self.assertEqual(asked, [{'watched': [], 'board': False}, {}, {}, {'watched': [], 'board': False}])
        self.assertLess(clock[0], 15)


class Sending(unittest.TestCase):
    def test_a_command_in_between(self):
        echo = "import sys,json\nfor l in sys.stdin: print(json.dumps({'result':{'watched':[json.loads(l)['n']]}}),flush=True)"
        with tempfile.NamedTemporaryFile('w', suffix='.py') as f:
            f.write(echo)
            f.flush()
            via = live.Via(f'{sys.executable} {f.name}')
            self.assertEqual([via.ask({'n': n})['result']['watched'] for n in (1, 2)], [[1], [2]])
            via.process.kill()
            via.process.wait()
            self.assertEqual(via.ask({'n': 3})['result']['watched'], [3], 'started again')
            via.close()


if __name__ == '__main__':
    unittest.main()
