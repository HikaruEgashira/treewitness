"""Build the Linux x86-64 Lambda deployment archive from pinned wheels."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZipFile, ZipInfo

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "dist"
DIST.mkdir(exist_ok=True)
archive = DIST / "local-quality.zip"
with tempfile.TemporaryDirectory() as directory:
    downloads = Path(directory) / "wheels"
    stage = Path(directory) / "package"
    subprocess.run([
        sys.executable, "-m", "pip", "download", "--require-hashes", "--only-binary=:all:",
        "--platform", "manylinux2014_x86_64", "--python-version", "3.13",
        "--implementation", "cp", "--no-deps", "--dest", str(downloads),
        "-r", str(ROOT / "requirements.txt"),
    ], check=True)
    for wheel in sorted(downloads.glob("*.whl")):
        with ZipFile(wheel) as library:
            library.extractall(stage)
    for name in ("app.py", "treewitness_core.py"):
        (stage / name).write_bytes((ROOT / name).read_bytes())
    with ZipFile(archive, "w") as output:
        for path in sorted(stage.rglob("*")):
            if path.is_file():
                info = ZipInfo(path.relative_to(stage).as_posix())
                info.create_system = 3
                info.external_attr = 0o100644 << 16
                output.writestr(info, path.read_bytes())
digest = hashlib.sha256(archive.read_bytes()).hexdigest()
print(digest)

for project in (ROOT, ROOT / "sdk"):
    subprocess.run([sys.executable, "-m", "pip", "wheel", "--no-deps",
                    "--wheel-dir", str(DIST), str(project)], check=True)
assets = [archive, *(DIST / name for name in
                     ("treewitness_core-0.2.0-py3-none-any.whl",
                      "treewitness_sdk-0.2.0-py3-none-any.whl"))]
(DIST / "SHA256SUMS").write_text("".join(
    f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  {asset.name}\n" for asset in assets
))
