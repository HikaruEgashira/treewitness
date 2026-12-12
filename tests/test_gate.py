import json
import unittest
from unittest.mock import patch

import gate


class GateTest(unittest.TestCase):
    sha = 'a' * 40
    good = dict(head_sha=sha, name='Treewitness', app=dict(id=6070083),
                id=1, status='completed', conclusion='success')

    @patch('gate.subprocess.check_output')
    def test_latest_official_run(self, api):
        for changes in [dict(app=dict(id=9)), dict(head_sha='b' * 40),
                        dict(name='Treewitness / local-quality'),
                        dict(conclusion='failure'), dict(conclusion='stale'),
                        dict(status='in_progress')]:
            api.return_value = json.dumps([dict(check_runs=[dict(self.good, id=2, **changes)]),
                                           dict(check_runs=[self.good])])
            if 'conclusion' in changes or 'status' in changes:
                with self.assertRaises(SystemExit), patch('gate.time.sleep', side_effect=SystemExit):
                    gate.verify('owner/repo', self.sha)
            else:
                gate.verify('owner/repo', self.sha)

    @patch('gate.subprocess.check_output', return_value='[{"check_runs":[]}]')
    def test_timeout_and_invalid_sha(self, api):
        with self.assertRaises(SystemExit):
            gate.verify('owner/repo', 'main')
        api.assert_not_called()
        with patch('gate.time.monotonic', side_effect=[0, 0, 0, 120, 120]):
            with self.assertRaisesRegex(SystemExit, 'Timed out'):
                gate.verify('owner/repo', self.sha)
