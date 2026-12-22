"""Offline worker and GitHub contract tests. No model calls or remote writes."""
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
from urllib.error import HTTPError

import tangent_worker as worker


class WorkerTests(unittest.TestCase):
    def setUp(self):
        self.options = SimpleNamespace(team="team", publisher=["mia"], adapter=None, timeout=30,
                                       harness="codex", draft_repo="owner/shop", draft_base="main")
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

    def test_conflict_rebases_sections_but_never_crosses_review_rounds(self):
        for next_round in (0, 5):
            latest = dict(self.task, version=6, shared=dict(self.task["shared"], round=next_round, document="Peer"))
            self.board.request.return_value = [latest]
            self.board.change.side_effect = [HTTPError("", 409, "", {}, None), latest]
            if next_round:
                with self.assertRaises(HTTPError):
                    worker.commit(self.board, self.task, "edit", "Lead")
            else:
                worker.commit(self.board, self.task, "edit", "Lead")
                self.assertEqual(self.board.change.call_args.kwargs["document"], "Peer\n\nLead")

    @patch("tangent_worker.subprocess.run")
    def test_model_only_gets_data_and_never_the_tangent_token(self, run):
        run.return_value.stdout = b'{"assignment":"test"}'
        self.options.draft_repo = None
        for name in ("codex", "claude"):
            self.options.harness = name
            with tempfile.TemporaryDirectory() as tmp:
                worker.invoke(self.options, self.task, {}, "split", Path(tmp))
            self.assertEqual(run.call_args.args[0][0], name)
            self.assertNotIn("TANGENT_AGENT_TOKEN", run.call_args.kwargs["env"])
            self.assertNotIn("ANTHROPIC_API_KEY", run.call_args.kwargs["env"])
            self.assertNotIn("OPENAI_API_KEY", run.call_args.kwargs["env"])
            self.assertNotIn("shell", run.call_args.kwargs)
            if name == "codex":
                command = " ".join(run.call_args.args[0])
                self.assertIn('web_search="disabled"', command)
                for feature in ("shell_tool", "apps", "plugins", "remote_plugin"):
                    self.assertIn(f"features.{feature}=false", command)

    def test_reject_unprotected_origin(self):
        for bad in ("http://external.example", "https://foo@example.org", "https://example.org/?q=foo"):
            with self.assertRaises(ValueError):
                worker.Board(bad, "placeholder")


if __name__ == "__main__":
    unittest.main()
