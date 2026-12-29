"""Offline worker and GitHub contract tests. No model calls or remote writes."""
import io
import json
import os
import subprocess
from pathlib import Path
import tempfile
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

import tangent_channel
import tangent_worker as worker


class WorkerTests(unittest.TestCase):
    def setUp(self):
        self.options = SimpleNamespace(team="team", publisher=["mia"], adapter=None, timeout=30,
                                       harness="codex", model=None, lease=90, pass_env=[], patience=5, draft_repo="owner/shop", draft_base="main")
        self.task = dict(id="6efe79f0-ed7d-45a9-b615-2244fe949ada", worker="eng", peer="qa", you="eng",
                         team_id="team", publisher="mia", shared={"round": 0, "assignment": "QA", "document": "Plan",
                         "require_pr": True, "together": True}, status="working", summary=None, version=4, feedback=None)
        self.board = Mock()
        self.board.request.return_value = [self.task]
        self.sha = "a" * 40
        self.pr = {"head": {"sha": self.sha, "ref": worker.branch_for(self.task), "repo": {"full_name": "owner/shop"}},
                   "base": {"ref": "main"}, "html_url": "https://github.com/owner/shop/pull/42"}

    @patch("tangent_worker.github")
    def test_new_draft_and_recovery_after_a_lost_response(self, api):
        for existing in (False, True):
            api.reset_mock()
            api.side_effect = [{"object": {"sha": self.sha}}, [self.pr] if existing else [], self.pr]
            self.assertEqual(worker.open_draft(self.board, self.task, self.options, self.sha), self.pr["html_url"])
            if existing:
                self.assertEqual(api.call_count, 2)
            else:
                self.assertTrue(api.call_args.args[1]["draft"])
                self.assertNotIn("feedback", json.dumps(api.call_args.args[1]))

    @patch("tangent_worker.github")
    def test_cancellation_and_head_movement_stop_drafts(self, api):
        self.board.request.return_value = []
        api.side_effect = [{"object": {"sha": "b" * 40}}, {"object": {"sha": self.sha}}, []]
        for _ in range(2):
            with self.assertRaises(ValueError):
                worker.open_draft(self.board, self.task, self.options, self.sha)
        self.assertEqual(api.call_count, 3)

    def test_claims_stay_inside_operator_scope(self):
        for key in ("publisher", "team_id"):
            task = dict(self.task, status="queued", **{key: "elsewhere"})
            worker.run_task(self.board, task, self.options, {})
        worker.run_task(self.board, dict(self.task, status="queued"), self.options, {})
        self.board.change.assert_not_called()

    def test_every_write_carries_its_round_and_lease_but_no_version(self):
        board = worker.Board("http://127.0.0.1:1", "token")
        with patch.object(board, "request", return_value={"version": 5}) as sent:
            for action, fields in (("append", {"text": "Plan"}), ("submit", {"summary": "s", "evidence": "e"})):
                self.assertEqual(worker.commit(board, dict(self.task, lease="x"), action, **fields)["lease"], "x")
                self.assertEqual(sent.call_args.args[1], dict(fields, action=action, round=0, lease="x"))
            worker.commit(board, dict(self.task, lease="x"), "proof", data=b"png")
            self.assertTrue(sent.call_args.args[0].endswith("/proof?round=0&lease=x"))

    def test_the_lead_only_assigns_teammates_it_was_offered(self):
        team = [dict(id="eng", state="working"), dict(id="qa", state="approved", available=True),
                dict(id="docs", state="approved", available=True), dict(id="gone", state="approved", available=False)]
        task = dict(self.task, team=team, shared=dict(self.task["shared"], assignment=None, require_pr=False), status="queued")
        self.options.draft_repo = None
        self.board.change.return_value = dict(task, status="working")
        self.board.request.return_value = [dict(task, status="working")]
        replies = [{"assignments": {"qa": "Test", "docs": "Explain", "gone": "x", "invented": "y"}},
                   {"section": "", "summary": "s", "evidence": "e"}]
        with patch("tangent_worker.invoke", side_effect=replies), patch("tangent_worker.tangent_channel.Channel"):
            worker.run_task(self.board, task, self.options, {})
        split = [c for c in self.board.change.call_args_list if c.args[1] == "split"]
        self.assertEqual(split[0].kwargs, {"assignments": {"qa": "Test", "docs": "Explain"}})

    def finish(self, board, result, **shared):
        """One run of a lead whose model already answered with `result`."""
        task = dict(self.task, status="queued", shared=dict(self.task["shared"], require_pr=False, **shared))
        self.options.draft_repo = None
        retry = worker.persist
        with patch("tangent_worker.invoke", side_effect=result), patch("tangent_worker.tangent_channel.Channel"), \
                patch("tangent_worker.persist", side_effect=lambda call, patience, *_: retry(call, patience, lambda _: False)):
            return worker.run_task(board, task, self.options, {})

    def test_an_unreachable_server_does_not_cost_finished_work(self):
        board, calls = worker.Board("http://127.0.0.1:1", "token"), []
        away = {"claim": [OSError()], "append": [HTTPError("", 503, "", {}, None), OSError()], "submit": [ConnectionError()] * 4}

        def answer(path, data=None, method=None):
            action = (data or {}).get("action")
            calls.append(data or {})
            if away.get(action):
                raise away[action].pop(0)
            return dict(self.task, lease="x", shared=dict(self.task["shared"], require_pr=False))
        with patch.object(board, "request", side_effect=answer), patch.object(worker.Contribution, "renew"):
            self.assertTrue(self.finish(board, [{"section": "Plan", "summary": "s", "evidence": "e"}]))
        sent = [c["action"] for c in calls if "action" in c]
        self.assertEqual(sent, ["claim"] * 2 + ["append"] * 3 + ["submit"] * 5)
        claims = {c["request_id"] for c in calls if c.get("action") == "claim"}
        self.assertEqual(len(claims), 1)

    def test_a_refusal_is_final(self):
        call = Mock(side_effect=HTTPError("", 409, "", {}, None))
        with self.assertRaises(HTTPError):
            worker.persist(call, 60)
        self.assertEqual(call.call_count, 1)

    def test_a_lead_that_needs_nobody_goes_on_alone(self):
        team = [dict(id="eng", state="working"), dict(id="qa", state="approved", available=True)]
        now = dict(self.task, team=team, lease="x", shared=dict(self.task["shared"], assignment=None, require_pr=False))
        self.board.change.return_value, self.board.request.return_value = now, [now]
        split = {"assignments": {}, "reason": "One small file"}
        self.assertTrue(self.finish(self.board, [split, {"section": "", "summary": "s", "evidence": "e"}], assignment=None))
        self.assertEqual([c.args[1] for c in self.board.change.call_args_list], ["claim", "alone", "submit"])
        self.assertEqual(self.board.change.call_args_list[1].kwargs, {"reason": "One small file"})

    def test_a_reviewer_runs_without_team_tools_and_sends_back_once(self):
        team = [dict(id="eng", role="lead", state="done"), dict(id="rev", role="reviewer", state="queued")]
        for back, action in ((False, "reopen"), (True, "submit")):
            shared = dict(self.task["shared"], sent_back=back, peer_status="queued")
            task = dict(self.task, you="rev", team=team, summary="Done", shared=shared, lease="x")
            board = Mock()
            board.change.return_value, board.request.return_value = task, []
            answer = json.dumps({"send_back": "No test", "summary": "Weak", "evidence": "Read"}).encode()
            with patch.object(worker.Contribution, "run", return_value=answer) as run, \
                    patch("tangent_worker.tangent_channel.Channel") as channel:
                worker.run_task(board, task, self.options, {})
            channel.assert_not_called()
            command, prompt = run.call_args.args[:2]
            self.assertIn("--ephemeral", command)
            self.assertEqual("That works once" in prompt, not back)
            self.assertEqual([c.args[1] for c in board.change.call_args_list], ["claim", action])

    @patch("tangent_worker.subprocess.Popen")
    def test_model_only_gets_data_and_never_the_tangent_token(self, run):
        run.return_value.communicate.return_value = (b'```json\n{"assignment":"test"}\n```', b'')
        run.return_value.returncode = 0
        prompts = []
        run.side_effect = lambda *_, stdin, **__: prompts.append(stdin.read()) or run.return_value
        self.options.draft_repo = None
        for name in ("codex", "claude"):
            self.options.harness = name
            with tempfile.TemporaryDirectory() as tmp:
                part = worker.Contribution(self.board, dict(self.task, lease="secret-lease"), 30)
                worker.invoke(self.options, dict(self.task, lease="secret-lease"), {}, "split", Path(tmp), part)
            self.assertNotIn(b"secret-lease", prompts[-1])
            self.assertIn(b"QA", prompts[-1])
            self.assertEqual(run.call_args.args[0][0], name)
            self.assertNotIn("TANGENT_AGENT_TOKEN", run.call_args.kwargs["env"])
            self.assertNotIn("ANTHROPIC_API_KEY", run.call_args.kwargs["env"])
            self.assertNotIn("OPENAI_API_KEY", run.call_args.kwargs["env"])
            self.assertNotIn("shell", run.call_args.kwargs)

    def test_a_lost_contribution_stops_the_local_process(self):
        for code in (404, 410):
            self.board.request.side_effect = HTTPError("", code, "", {}, None)
            started = time.monotonic()
            with tempfile.TemporaryDirectory() as tmp, worker.Contribution(self.board, dict(self.task, lease="x"), .1) as part:
                with self.assertRaises(RuntimeError):
                    part.run(["sleep", "30"], "", tmp, {"PATH": os.environ["PATH"]}, 60)
            self.assertLess(time.monotonic() - started, 10)
        self.assertEqual(self.board.request.call_args.args[1], {"lease": "x", "received": 0})

    def test_an_offline_moment_does_not_stop_the_process(self):
        self.board.request.side_effect = OSError()
        with tempfile.TemporaryDirectory() as tmp, worker.Contribution(self.board, self.task, .05) as part:
            self.assertEqual(part.run(["sh", "-c", "sleep .3; cat"], "ok", tmp, {"PATH": os.environ["PATH"]}, 60), b"ok")

    def test_a_failed_process_is_reported_at_once_without_its_output(self):
        self.board.request.return_value = {}
        with patch("sys.stderr"), self.assertRaises(subprocess.CalledProcessError), tempfile.TemporaryDirectory() as tmp:
            with worker.Contribution(self.board, dict(self.task, lease="x"), 30) as part:
                part.run(["sh", "-c", "echo private-path >&2; exit 3"], "", tmp, {"PATH": os.environ["PATH"]}, 60)
        body = self.board.request.call_args.args[1]
        self.assertTrue(body["stopped"])
        self.assertNotIn("private-path", json.dumps(body))

    def test_released_work_is_picked_up_again(self):
        self.assertEqual(worker.phase(dict(self.task, state="queued")), "queued")
        self.assertEqual(worker.phase(dict(self.task, state="stalled")), "working")

    def test_channel_only_answers_its_own_process_and_hides_the_lease(self):
        self.board.request.return_value = {"version": 5}
        part = worker.Contribution(self.board, dict(self.task, lease="hidden"), 30)
        call = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "send_message", "arguments": {"to": "peer", "kind": "note", "body": "hi", "lease": "forged", "id": "other"}}})
        with tangent_channel.Channel(part, None) as channel:
            def post(**headers):
                with urlopen(Request(channel.url, call.encode(), headers)) as res:
                    return json.load(res)
            good = {"Authorization": "Bearer " + channel.token}
            for bad in ({}, {"Authorization": "Bearer nope"}, dict(good, Origin="https://evil.example")):
                with self.assertRaises(HTTPError) as refused:
                    post(**bad)
                self.assertEqual(refused.exception.code, 403)
            self.board.request.assert_not_called()
            self.assertNotIn("hidden", json.dumps(post(**good)))
            path, body = self.board.request.call_args.args
            self.assertEqual(path, f"/api/agent-work/{self.task['id']}/messages")
            self.assertEqual(len(body.pop("request_id")), 36)
            self.assertEqual(body, {"to": "peer", "kind": "note", "body": "hi", "lease": "hidden"})

    def answers(self, *texts):
        """A CLI that gives these answers, one for each start, and the commands and prompts it got."""
        seen, queue = [], list(texts)

        def start(command, stdin, **kwargs):
            proc, text = Mock(returncode=0), queue.pop(0)
            seen.append((command, stdin.read().decode()))
            proc.poll.return_value = 0

            def communicate(timeout):
                if command[0] == "claude":
                    return text.encode(), b""
                Path(command[command.index("-o") + 1]).write_text(text)
                return b'{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}\n{"type":"turn.completed"}\n', b""
            proc.communicate = communicate
            return proc
        return seen, patch("tangent_worker.subprocess.Popen", side_effect=start)

    def work(self, part):
        with tempfile.TemporaryDirectory() as tmp, tangent_channel.Channel(part, None) as channel:
            return worker.work(self.options, self.task, {}, Path(tmp), part, channel)

    def test_a_waiting_agent_goes_on_in_the_same_restricted_session(self):
        news = {"reason": "message", "cursor": 9, "messages": [{"seq": 9, "body": "Use the cart ID"}], "team": []}
        self.board.request.side_effect = lambda path, *_: dict(news) if path.endswith("/wait") else {}
        done = '{"section":"","summary":"s","evidence":"e"}'
        for name, limits in (("codex", worker.CODEX), ("claude", worker.CLAUDE)):
            self.options.harness = name
            part = worker.Contribution(self.board, dict(self.task, lease="hidden"), 30)
            seen, cli = self.answers('{"waiting":true}', done)
            with cli, patch("tangent_worker.subprocess.run") as tidy:
                self.assertEqual(self.work(part)["summary"], "s")
            (first, _), (second, prompt) = seen
            session = second[second.index("resume" if name == "codex" else "--resume") + 1]
            for command in (first, second):
                self.assertIn(" ".join(limits), " ".join(command))
                self.assertIn("mcp", " ".join(command))
            self.assertNotIn("--ephemeral", first)
            # Codex refuses this one when it resumes.
            self.assertEqual(["--no-subagents" in command for command in (first, second)], [name == "codex", False])
            self.assertTrue(name == "codex" or first[first.index("--session-id") + 1] == session)
            self.assertIn("Use the cart ID", prompt)
            self.assertNotIn("cursor", prompt)
            self.assertNotIn("hidden", prompt)
            self.assertEqual(part.received, 9)
            # Only this conversation is deleted, or the folder made for it.
            command = tidy.call_args.args[0]
            self.assertTrue(command[-1] == session if name == "codex" else "tmp" in command[-1])

    def test_an_agent_cannot_wait_forever(self):
        self.options.harness = "claude"
        self.board.request.side_effect = lambda path, *_: {"reason": "teammate_waiting", "cursor": 0, "messages": []}
        part = worker.Contribution(self.board, self.task, 30)
        seen, cli = self.answers(*['{"waiting":true}'] * 4)
        with cli, patch("tangent_worker.subprocess.run"), self.assertRaises(RuntimeError):
            self.work(part)
        self.assertIn("Finish now", seen[-1][1])
        self.assertNotIn("Finish now", seen[-2][1])

    def test_a_lead_with_a_pull_request_goes_on_until_the_others_are_done(self):
        self.options.harness = "claude"
        team = [dict(id="eng", state="working", role="lead"), dict(id="qa", state="working", role="peer"), dict(id="gone", state="queued", late=True),
                dict(id="off", state="queued", available=False), dict(id="check", state="queued", role="reviewer")]

        def answer(path, *_):
            if path.endswith("/wait"):
                team[1]["state"] = "done"
                return {"reason": "nobody_to_answer", "cursor": 0, "messages": []}
            return [dict(self.task, team=team)] if path == worker.API else {}
        self.board.request.side_effect = answer
        seen, cli = self.answers(*['{"section":"","summary":"%s","evidence":"e"}' % s for s in ("early", "with QA")])
        with cli, patch("tangent_worker.subprocess.run"):
            self.assertEqual(self.work(worker.Contribution(self.board, self.task, 30))["summary"], "with QA")
        self.assertEqual(len(seen), 2)

    def test_a_worker_stays_in_its_own_repository(self):
        self.options.adapter = Path("/adapter")
        for repository, base in (("owner/other", "main"), ("owner/shop", "next")):
            code = dict(repository=repository, base=base, commit=self.sha)
            worker.run_task(self.board, dict(self.task, status="queued", shared=dict(self.task["shared"], code=code)), self.options, {})
        self.board.change.assert_not_called()
        self.assertFalse(worker.elsewhere(dict(self.task, shared={"code": dict(repository="Owner/Shop", base="main")}), self.options))

    def test_a_failed_first_run_leaves_no_conversation_behind(self):
        thread = "0199a213-81c0-7800-8aa1-bbab2a035a53"
        start = """echo '{"type":"thread.started","thread_id":"%s"}'; """ % thread
        self.board.request.return_value = {}
        self.options.timeout = .5
        for ending in ("exit 1", "sleep 30", "printf '{\"type\":\"thread.started\",'; exit 1"):
            with tempfile.TemporaryDirectory() as tmp:
                cli = Path(tmp) / "codex"
                cli.write_text('#!/bin/sh\nif [ "$1" = delete ]; then echo "$@" >> "$(dirname "$0")/deleted"; exit; fi\n' + start + ending)
                cli.chmod(0o700)
                part = worker.Contribution(self.board, self.task, 30)
                started = time.monotonic()
                with patch.dict(os.environ, PATH=tmp + ":" + os.environ["PATH"]), patch("sys.stderr"):
                    with self.assertRaises(subprocess.SubprocessError):
                        self.work(part)
                self.assertLess(time.monotonic() - started, 10)
                self.assertEqual((Path(tmp) / "deleted").read_text(), f"delete --force {thread}\n", ending)

    def test_a_long_prompt_reaches_a_slow_process(self):
        part = worker.Contribution(self.board, self.task, 30)
        out = part.run(["sh", "-c", "sleep 1.5; wc -c"], "x" * 1_000_000, "/", {"PATH": os.environ["PATH"]}, 15)
        self.assertEqual(int(out), 1_000_000)

    @patch("tangent_worker.NOT_STARTED", 0)
    def test_the_notice_survives_other_news(self):
        self.options.harness, waits = "claude", []

        def answer(path, *_):
            if not path.endswith("/wait"):
                return {}
            waits.append(1)
            first = len(waits) == 1
            return {"reason": "message" if first else "timeout", "cursor": 1, "team": [{"id": "qa", "state": "queued"}],
                    "messages": [{"seq": 1, "body": "hi"}] if first else []}
        self.board.request.side_effect = answer
        seen, cli = self.answers('{"waiting":true}', '{"waiting":true}', '{"section":"","summary":"s","evidence":"e"}')
        with cli, patch("tangent_worker.subprocess.run"):
            self.work(worker.Contribution(self.board, self.task, 30))
        self.assertIn(tangent_channel.REASONS["not_started"], seen[-1][1])

    def test_an_agent_hears_once_that_nobody_has_started(self):
        state = {"state": "queued"}
        self.board.request.side_effect = lambda path, *_: {"reason": "timeout", "cursor": 0, "messages": [], "team": [
            {"id": "eng", "state": "working"}, {"id": "docs", "state": "done"}, dict(state, id="qa")]}
        part = worker.Contribution(self.board, self.task, 30)
        self.assertEqual(part.rest(60, 0)["reason"], "not_started")
        self.assertEqual(part.rest(0, None)["reason"], "timeout")
        state["state"] = "working"
        self.assertEqual(part.rest(0, 0)["reason"], "timeout")

    def runner(self, run, **options):
        """A worker whose board offers one task after another, with `run` in place of the work itself."""
        for key, value in dict(self.options.__dict__, parallel=1, resume=None, **options).items():
            setattr(self.options, key, value)
        runner = worker.Runner(self.board, self.options, "/profiles")
        self.addCleanup(patch.stopall)
        patch("tangent_worker.run_task", side_effect=run).start()
        return runner

    def test_a_waiting_agent_gives_its_place_to_the_next_task(self):
        tasks = [dict(self.task, id=name, status="queued") for name in ("b", "a")]
        order, second = [], threading.Event()

        def run(board, task, options, profiles, resume, turn):
            order.append(task["id"])
            if len(order) == 1:
                turn.give()
                self.assertTrue(second.wait(5), "the other task never started")
                turn.take()
            else:
                second.set()
            return task
        runner = self.runner(run)
        self.board.request.side_effect = lambda path, *_: tasks if path == worker.API else {}
        self.assertTrue(runner.look())
        runner.finish(10)
        self.assertEqual((sorted(order), runner.failures, runner.active), (["a", "b"], 0, {}))

    def test_work_offered_again_during_the_last_run_is_not_missed(self):
        task, runs = dict(self.task, status="queued"), []
        done = threading.Event()

        def run(*args):
            runs.append(1)
            if len(runs) == 1:
                runner.look()  # The event arrives before this run is over.
            else:
                self.board.request.side_effect = lambda path, *_: []
                done.set()
            return task
        runner = self.runner(run)
        self.board.request.side_effect = lambda path, *_: [task] if path == worker.API else {}
        runner.look()
        self.assertTrue(done.wait(5))
        runner.finish(5)
        self.assertEqual(len(runs), 2)

    def test_stopping_the_worker_stops_the_model_and_tells_the_board(self):
        self.board.request.side_effect = lambda path, *_: [dict(self.task, status="queued")] if path == worker.API else {}
        ready = threading.Event()

        def run(board, task, options, profiles, resume, turn):
            with worker.Contribution(board, dict(task, lease="x"), 30, turn) as part:
                ready.set()
                part.run(["sleep", "30"], "", "/", {"PATH": os.environ["PATH"]}, 60)
        runner = self.runner(run)
        with patch("sys.stderr"):
            runner.look()
            self.assertTrue(ready.wait(5))
            started = time.monotonic()
            runner.quit()
        self.assertLess(time.monotonic() - started, 5)
        self.assertTrue(self.board.request.call_args.args[1]["stopped"])
        self.assertEqual(runner.active, {})

    def test_finished_work_waits_for_the_connection(self):
        self.board.request.side_effect = [OSError()] * 5 + [{}]
        part = worker.Contribution(self.board, self.task, 30)
        with patch.object(part.closed, "wait", return_value=False), patch.object(part.lost, "wait", return_value=False):
            self.assertTrue(part.tell("Saving the result", 300))

    def test_a_message_is_confirmed_only_once_the_agent_has_it(self):
        self.board.request.return_value = {"reason": "message", "cursor": 4, "messages": [], "next": "x"}
        part = worker.Contribution(self.board, self.task, 30)
        with tangent_channel.Channel(part, None) as channel:
            def call(name, **arguments):
                body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}
                with urlopen(Request(channel.url, json.dumps(body).encode(), {"Authorization": "Bearer " + channel.token})) as res:
                    return res.read().decode()
            self.assertNotIn("cursor", call("wait_for_messages"))
            self.assertEqual((part.offered, part.received), (4, 0))
            call("report_progress", doing="Reading")
            self.assertEqual(self.board.request.call_args.args[1]["received"], 4)

    def test_a_lost_answer_repeats_the_same_message(self):
        self.board.request.side_effect = [OSError(), {"seq": 1}]
        part = worker.Contribution(self.board, self.task, 30)
        with tangent_channel.Channel(part, None) as channel, patch.object(part.closed, "wait", return_value=False):
            channel.tool("send_message", {"to": "lead", "kind": "note", "body": "hi"})
        first, second = (c.args[1]["request_id"] for c in self.board.request.call_args_list)
        self.assertEqual(first, second)

    def test_channel_token_is_never_in_arguments_or_files(self):
        with tangent_channel.Channel(Mock(), None) as channel, tempfile.TemporaryDirectory() as tmp:
            flags = tangent_channel.codex_flags(channel) + tangent_channel.claude_flags(tmp)
            self.assertNotIn(channel.token, " ".join(flags) + (Path(tmp) / "team-mcp.json").read_text())

    def test_a_refused_start_says_what_to_do(self):
        def said(code, body=b""):
            return worker.refusal(HTTPError("", code, "", {}, io.BytesIO(body)))
        self.assertIn("Get a new token", said(401))
        self.assertIn("403: Board access denied. Check --team", said(403, b'{"error":{"message":"Board access denied"}}'))
        self.assertIn("500: no reason given", said(500, b"<html>"))
        for exc in (HTTPError("", 401, "", {}, io.BytesIO()), URLError("refused")):
            with patch.object(worker, "main", side_effect=exc), patch("sys.stderr", io.StringIO()) as err:
                self.assertEqual(worker.start(), 1)
            self.assertNotIn("Traceback", err.getvalue())

    def test_reject_unprotected_origin(self):
        for bad in ("http://external.example", "https://foo@example.org", "https://example.org/?q=foo"):
            with self.assertRaises(ValueError):
                worker.Board(bad, "placeholder")


if __name__ == "__main__":
    unittest.main()
