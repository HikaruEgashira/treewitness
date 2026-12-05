"""Build the Linux x86-64 Lambda deployment archive from pinned wheels."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "dist"
DIST.mkdir(exist_ok=True)
archive = DIST / "local-quality.zip"
with tempfile.TemporaryDirectory() as directory:
    stage = Path(directory)
    subprocess.run([
        sys.executable, "-m", "pip", "install", "--only-binary=:all:",
        "--platform", "manylinux2014_x86_64", "--python-version", "3.13",
        "--implementation", "cp", "--no-compile", "--no-deps", "--target", directory,
        "-r", str(ROOT / "requirements.txt"),
    ], check=True)
    for name in ("app.py", "verifier.py"):
        (stage / name).write_bytes((ROOT / name).read_bytes())
    with ZipFile(archive, "w") as output:
        for path in sorted(stage.rglob("*")):
            if path.is_file():
                info = ZipInfo(path.relative_to(stage).as_posix())
                info.create_system = 3
                info.external_attr = 0o100644 << 16
                output.writestr(info, path.read_bytes(), compress_type=ZIP_DEFLATED)
digest = hashlib.sha256(archive.read_bytes()).hexdigest()
(DIST / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n")
print(digest)
