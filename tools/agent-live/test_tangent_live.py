"""Run with: python3 tools/agent-live/test_tangent_live.py"""
import json
import os
from pathlib import Path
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
