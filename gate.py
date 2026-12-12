import json
import os
import re
import subprocess
import time


def verify(repo, sha):
    if not re.fullmatch('[0-9a-f]{40}', sha):
        raise SystemExit('Expected a full lowercase commit SHA')
    endpoint = (f'repos/{repo}/commits/{sha}/check-runs?filter=all'
                '&app_id=6070083&check_name=Treewitness&per_page=100')
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        data = subprocess.check_output(
            ['gh', 'api', '--paginate', '--slurp', endpoint],
            timeout=deadline - time.monotonic())
        runs = (run for page in json.loads(data) for run in page['check_runs']
                if run['head_sha'] == sha and run['name'] == 'Treewitness'
                and run['app']['id'] == 6070083)
        latest = max(runs, key=lambda run: run['id'], default=None)
        if latest and latest['status'] == 'completed':
            if latest['conclusion'] != 'success':
                raise SystemExit('Treewitness did not succeed')
            if time.monotonic() < deadline:
                return
        time.sleep(max(0, min(5, deadline - time.monotonic())))
    raise SystemExit('Timed out waiting for Treewitness')


if __name__ == '__main__':
    verify(os.environ['GITHUB_REPOSITORY'], os.environ['TARGET_SHA'])
