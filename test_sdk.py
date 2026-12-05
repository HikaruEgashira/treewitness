import hashlib
from pathlib import Path
import subprocess
import tempfile
import unittest

from sdk.treewitness_sdk import record


class ClientRecordTest(unittest.TestCase):
    def test_matches_git_with_nested_paths_and_existing_record(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def git(*args):
                return subprocess.check_output(["git", "-C", directory, *args])
            git("init", "-q")
            evidence = root / ".github/local-runs/quality"
            evidence.parent.mkdir(parents=True)
            evidence.write_bytes(b"stale")
            (root / "client\nfile").write_bytes(b"tested")
            git("add", ".")
            tree = git("write-tree").decode().strip()
            listing = git("ls-tree", "-rz", tree, "--", "client\nfile")
            expected = hashlib.sha1(b"blob " + str(len(listing)).encode() + b"\0" + listing)
            self.assertEqual(record(root, tree), f"quality-v1 {expected.hexdigest()}\n".encode())
