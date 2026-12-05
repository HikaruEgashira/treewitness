"""Exercise the verifier against a known public GitHub commit using gh auth."""
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from treewitness_core import verify


def get(path):
    result = subprocess.run(["gh", "api", path], check=True, capture_output=True)
    return json.loads(result.stdout)


digest = verify(get, "plenoai/pleno-dlp", "d2b023dede8d478c2d78fc7cc8aebe33e572c8ac",
                "2f4ad53f9cd372b9763da05e8d0c7c3e0f8f0395")
if digest != "de47cbf67b729b838ebcc8dfa3d8ba2de3163291":
    raise SystemExit("historical digest mismatch")
print(digest)
