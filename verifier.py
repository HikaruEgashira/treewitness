"""Read-only GitHub verification for pleno-dlp's quality-v1 record."""

import hashlib
import re

RECORD = b".github/local-runs/quality"
KINDS = {"040000": "tree", "100644": "blob", "100755": "blob",
         "120000": "blob", "160000": "commit"}


class Rejected(ValueError):
    """The requested commit does not satisfy the configured quality policy."""


def oid(value):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{40}", value):
        raise Rejected("invalid Git object ID")
    return value


def object_hash(kind, data):
    header = kind + b" " + str(len(data)).encode() + b"\0"
    return hashlib.sha1(header + data, usedforsecurity=False).hexdigest()


def check_tree(api, prefix, root):
    tree = api(f"{prefix}/trees/{root}?recursive=1")
    if tree.get("sha") != root or tree.get("truncated") is not False:
        raise Rejected("incomplete Git tree")
    directories = {b"": root}
    children = {}
    leaves = {}
    seen = set()
    for entry in tree["tree"]:
        # A lossy conversion from raw Git bytes to GitHub JSON cannot pass
        # the reconstructed tree object ID check below.
        try:
            path = entry["path"].encode("utf-8")
        except UnicodeEncodeError as exc:
            raise Rejected("unrepresentable Git path") from exc
        if (b"\0" in path or path in seen or
                any(part in (b"", b".", b"..") for part in path.split(b"/"))):
            raise Rejected("invalid or duplicate Git path")
        seen.add(path)
        mode, kind, sha = entry["mode"], entry["type"], oid(entry["sha"])
        if mode not in KINDS or KINDS[mode] != kind:
            raise Rejected("invalid Git entry mode or type")
        parent, _, name = path.rpartition(b"/")
        sort_key = name + (b"/" if kind == "tree" else b"")
        raw = mode.lstrip("0").encode() + b" " + name + b"\0" + bytes.fromhex(sha)
        children.setdefault(parent, []).append((sort_key, raw))
        if kind == "tree":
            directories[path] = sha
        else:
            leaves[path] = (mode, kind, sha)
    if children.keys() - directories.keys():
        raise Rejected("missing parent tree")
    for path, expected in directories.items():
        data = b"".join(raw for _, raw in sorted(children.get(path, ())))
        if object_hash(b"tree", data) != expected:
            raise Rejected("Git tree content mismatch")
    record = leaves.pop(RECORD, None)
    if record is None or record[1] != "blob":
        raise Rejected("missing quality record")
    data = bytearray()
    for path, fields in sorted(leaves.items()):
        data.extend(" ".join(fields).encode() + b"\t" + path + b"\0")
    digest = object_hash(b"blob", data)
    expected = f"quality-v1 {digest}\n".encode()
    if object_hash(b"blob", expected) != record[2]:
        raise Rejected("quality record mismatch")
    return digest


def verify(api, repo, sha, base, *, is_verified=None, mark_verified=None):
    """Verify (base, sha] on the first-parent path and the record at sha.

    Cache callbacks must be private to the verifier and scoped to repository
    identity, policy version and base. API transport errors propagate for retry.
    """
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo) or any(
            part in (".", "..") for part in repo.split("/")):
        raise Rejected("invalid repository")
    current, anchor = oid(sha), None if base is None else oid(base)
    if current == anchor:
        raise Rejected("tip must follow the configured trusted base")
    prefix = f"/repos/{repo}/git"
    seen = set()
    root = None
    while current != anchor:
        if current in seen:
            raise Rejected("cycle in first-parent history")
        seen.add(current)
        if root is not None and is_verified and is_verified(current):
            break
        commit = api(f"{prefix}/commits/{current}")
        if commit.get("sha") != current or commit["verification"].get("verified") is not True:
            raise Rejected("unverified commit on first-parent path")
        if root is None:
            root = oid(commit["tree"]["sha"])
        if not commit["parents"]:
            if anchor is None:
                break
            raise Rejected("configured base missing on first-parent path")
        current = oid(commit["parents"][0]["sha"])
    digest = check_tree(api, prefix, root)
    if mark_verified:
        mark_verified(sha)
    return digest
