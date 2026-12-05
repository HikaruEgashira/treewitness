"""Client API for quality-v1 records."""
import argparse
from pathlib import Path
import subprocess
import sys

from treewitness_core import RECORD, object_hash, verify

__all__ = ["record", "verify"]


def record(repository=".", revision="HEAD"):
    """Return record bytes for a tested commit. Paths retain their Git encoding."""
    listing = subprocess.check_output(
        ["git", "ls-tree", "-rz", "--full-tree", "--end-of-options", revision],
        cwd=repository,
    )
    entries = [entry for entry in listing.split(b"\0")
               if entry and entry.split(b"\t", 1)[1] != RECORD]
    entries.sort(key=lambda entry: entry.split(b"\t", 1)[1])
    digest = object_hash(b"blob", b"".join(entry + b"\0" for entry in entries))
    return f"quality-v1 {digest}\n".encode()


def main():
    parser = argparse.ArgumentParser(description="Print the quality record for a tested commit")
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    parser.add_argument("--revision", default="HEAD")
    args = parser.parse_args()
    sys.stdout.buffer.write(record(args.repo, args.revision))
