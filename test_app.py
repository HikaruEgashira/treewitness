import base64
import hashlib
import hmac
import json
import os
import unittest
from unittest.mock import Mock, patch

import app

SHA = "a" * 40
BASE = "b" * 40
REPO = {"id": 1, "full_name": "Example/Code", "private": True}
RULE = {"installation_id": 2, "repository_id": 1, "trusted_base": BASE}
JOB = {"repo": "example/code", "repo_id": 1, "install": 2, "private": True, "sha": SHA}


class AppTest(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.dict(os.environ, {
            "APP_ID": "7", "PUBLIC_ENROLLMENT": "true", "STATE_TABLE": "state",
            "REPO_POLICIES": json.dumps({"example/code": RULE}),
            "INSTALLATION_HOURLY_LIMIT": "5", "GLOBAL_HOURLY_LIMIT": "50",
        }))

    def envelope(self):
        raw = json.dumps({"ref": "refs/heads/main", "after": SHA, "repository": REPO,
                          "installation": {"id": 2}}).encode()
        return {"requestContext": {"http": {"method": "POST"}}, "isBase64Encoded": True,
                "body": base64.b64encode(raw).decode(), "headers": {
                    "X-GitHub-Event": "push", "X-Hub-Signature-256": "sha256=" +
                    hmac.new(b"test-secret", raw, hashlib.sha256).hexdigest()}}

    def test_webhook_authentication_retry_and_replay(self):
        event = self.envelope()
        enqueue = self.enterContext(patch.object(app, "enqueue"))
        seen = self.enterContext(patch.object(app, "get_item", return_value={}))
        marker = self.enterContext(patch.object(app, "put_marker"))
        self.enterContext(patch.object(app, "secret", return_value="test-secret"))
        self.assertEqual(app.webhook(event, None)["statusCode"], 202)
        enqueue.assert_called_once_with(JOB)
        marker.assert_called_once()
        seen.return_value = {"pk": {"S": "delivery"}}
        event["headers"]["X-GitHub-Delivery"] = "untrusted-replay-id"
        self.assertEqual(app.webhook(event, None)["statusCode"], 200)
        enqueue.assert_called_once()
        event["body"] = base64.b64encode(b"{}").decode()
        self.assertEqual(app.webhook(event, None)["statusCode"], 401)
        enqueue.assert_called_once()
        seen.return_value = {}
        enqueue.side_effect = RuntimeError("unavailable")
        with self.assertRaises(RuntimeError):
            app.webhook(self.envelope(), None)
        marker.assert_called_once()

    def test_policy_identity_and_visibility(self):
        self.assertEqual(app.select_policy("example/code", 1, 2, True), (True, BASE))
        for name, rid, install, private in [
                ("example/code", 3, 2, False), ("example/code", 1, 4, False),
                ("new/name", 1, 2, False), ("new/name", 3, 2, True)]:
            self.assertFalse(app.select_policy(name, rid, install, private)[0])
        self.assertEqual(app.select_policy("new/name", 3, 2, False), (True, None))
        self.assertEqual(app.event_jobs("push", {"ref": "refs/tags/main",
                         "after": SHA, "repository": REPO, "installation": {"id": 2}}), [])
        self.assertEqual(app.event_jobs("installation", {"action": "created",
            "repositories": [REPO], "installation": {"id": 2}}), [{**JOB, "sha": None}])

    def test_claim_atomic_limits_and_completed_skip(self):
        ddb = Mock()
        ddb.get_item.return_value = {}
        with patch.object(app, "aws", return_value=ddb):
            self.assertTrue(app.claim("key", 2, "owner"))
            transaction = ddb.transact_write_items.call_args.kwargs["TransactItems"]
            self.assertEqual(len(transaction), 3)
            self.assertIn("ConditionExpression", transaction[0]["Put"])
            limits = [u["Update"]["ExpressionAttributeValues"][":limit"]["N"]
                      for u in transaction[1:]]
            self.assertEqual(limits, ["5", "50"])
            ddb.get_item.return_value = {"Item": {"done": {"BOOL": True}}}
            self.assertFalse(app.claim("key", 2, "owner"))
            ddb.transact_write_items.assert_called_once()

    def test_worker_exact_sha_and_fail_closed(self):
        self.enterContext(patch.object(app, "claim", return_value=True))
        self.enterContext(patch.object(app, "token_for", return_value="token"))
        self.enterContext(patch.object(app, "github", return_value=REPO))
        verify = self.enterContext(patch.object(app.verifier, "verify", return_value="digest"))
        check = self.enterContext(patch.object(app, "check"))
        finish = self.enterContext(patch.object(app, "finish"))
        app.process(JOB)
        self.assertEqual(verify.call_args.args[1:], ("example/code", SHA, BASE))
        self.assertEqual(check.call_args.args[2], SHA)
        self.assertEqual(check.call_args.args[4], "success")
        verify.side_effect = app.verifier.Rejected("invalid")
        app.process(JOB)
        self.assertEqual(check.call_args.args[4], "failure")
        verify.side_effect = OSError("temporary failure")
        with self.assertRaises(OSError):
            app.process(JOB)
        self.assertEqual(check.call_count, 2)
        self.assertEqual(finish.call_count, 2)

    def test_initial_lookup_requires_quota_before_github(self):
        with (patch.object(app, "get_item", return_value={}),
              patch.object(app, "claim", side_effect=RuntimeError("quota")),
              patch.object(app, "token_for") as token,
              self.assertRaises(RuntimeError)):
            app.process({**JOB, "sha": None, "occurrence": "event-1"})
        token.assert_not_called()

    def test_public_install_without_quality_record_skips_history_and_check(self):
        repo = {"full_name": "public/example", "id": 333, "private": False}
        job = dict(JOB, repo="public/example", repo_id=333, private=False)
        with (patch.object(app, "claim", return_value=True),
              patch.object(app, "token_for", return_value="token"),
              patch.object(app, "github", side_effect=[repo, {"tree": {"sha": SHA}}, {"tree": []}]),
              patch.object(app, "finish") as finish,
              patch.object(app.verifier, "verify") as verify, patch.object(app, "check") as check):
            app.process(job)
            verify.assert_not_called()
            check.assert_not_called()
            finish.assert_called_once()

    def test_check_recovers_from_lost_create_response(self):
        own = {"app": {"id": 7}, "external_id": "commit-key", "head_sha": SHA,
               "conclusion": "success"}
        with patch.object(app, "github", return_value={"check_runs": [own], "total_count": 1}) as api:
            app.check("token", JOB, SHA, "commit-key", "success", "summary")
            self.assertEqual(api.call_count, 1)
            own["app"]["id"] = 8
            app.check("token", JOB, SHA, "commit-key", "success", "summary")
            self.assertEqual(api.call_args.args[3]["name"], app.CHECK)
            self.assertEqual(api.call_args.args[3]["head_sha"], SHA)

    def test_reconcile_retries_only_latest_failed_delivery(self):
        def delivery(number, guid, code):
            return {"id": number, "guid": guid, "status_code": code, "event": "push",
                    "delivered_at": "2025-01-01T00:00:00Z"}
        deliveries = [delivery(3, "a", 202), delivery(2, "b", 500), delivery(1, "a", 500)]
        with (patch.object(app, "enqueue") as enqueue, patch.object(app, "jwt", return_value="jwt"),
              patch.object(app.time, "time", return_value=1735693200),
              patch.object(app, "github", side_effect=[deliveries, None]) as api):
            app.reconcile({}, None)
            enqueue.assert_called_once_with({**JOB, "sha": None, "occurrence": f"schedule#{1735693200 // 900}"})
            self.assertEqual(api.call_count, 2)
            self.assertEqual(api.call_args.args, ("jwt", "/app/hook/deliveries/2/attempts", "POST"))
