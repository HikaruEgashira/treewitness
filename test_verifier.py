import unittest

from treewitness_core import Rejected, object_hash, verify

BASE = "1" * 40
MID = "2" * 40
TIP = "3" * 40
REPO = "example/repo"
PREFIX = f"/repos/{REPO}/git"


def fixture(extra=b"", suffix=b"\n"):
    # Construct raw Git object bytes independently from the REST entries.
    blob = "a" * 40
    paths = [(b"a.b", b"100644", b"blob"), (b"a/exe\t\n", b"100755", b"blob"),
             (b"link", b"120000", b"blob"), (b"sub", b"160000", b"commit")]
    listing = b"".join(mode + b" " + kind + b" " + blob.encode() + b"\t" + path + b"\0"
                       for path, mode, kind in paths)
    digest = object_hash(b"blob", listing)
    record = object_hash(b"blob", b"quality-v1 " + digest.encode() + extra + suffix)

    def tree(items):
        return object_hash(b"tree", b"".join(mode + b" " + name + b"\0" + bytes.fromhex(sha)
                                            for mode, name, sha in items))

    runs = tree([(b"100644", b"quality", record)])
    github = tree([(b"40000", b"local-runs", runs)])
    a = tree([(b"100755", b"exe\t\n", blob)])
    root = tree([(b"40000", b".github", github), (b"100644", b"a.b", blob),
                 (b"40000", b"a", a), (b"120000", b"link", blob), (b"160000", b"sub", blob)])
    rows = [(path.decode(), mode.decode(), kind.decode(), blob) for path, mode, kind in paths]
    rows += [("a", "040000", "tree", a), (".github", "040000", "tree", github),
             (".github/local-runs", "040000", "tree", runs),
             (".github/local-runs/quality", "100644", "blob", record)]
    objects = {f"{PREFIX}/trees/{root}?recursive=1": {
        "sha": root, "truncated": False,
        "tree": [dict(path=p, mode=m, type=k, sha=h) for p, m, k, h in reversed(rows)]}}
    for sha, parents in [(TIP, [MID, BASE]), (MID, [BASE]), (BASE, [])]:
        objects[f"{PREFIX}/commits/{sha}"] = {
            "sha": sha, "tree": {"sha": root}, "verification": {"verified": True},
            "parents": [{"sha": parent} for parent in parents]}
    return objects, digest


class VerifierTest(unittest.TestCase):
    def test_modes_order_recursive_paths_and_record(self):
        objects, expected = fixture()
        written = []
        self.assertEqual(verify(objects.__getitem__, REPO, TIP, BASE, mark_verified=written.append),
                         expected)
        self.assertEqual(written, [TIP])

    def test_exact_record_bytes(self):
        for extra, suffix in [(b" ", b"\n"), (b"", b""), (b"", b"\r\n")]:
            objects, _ = fixture(extra, suffix)
            with self.subTest(extra=extra, suffix=suffix), self.assertRaises(Rejected):
                verify(objects.__getitem__, REPO, TIP, BASE, mark_verified=self.fail)

    def test_incomplete_and_lossy_tree(self):
        for mutation in ("truncated", "lossy", "mode"):
            objects, _ = fixture()
            tree = next(iter(objects.values()))
            if mutation == "truncated":
                tree["truncated"] = True
            elif mutation == "lossy":
                tree["tree"][-1]["path"] = "a\ufffdb"
            else:
                tree["tree"][-1]["mode"] = "100755"
            with self.subTest(mutation=mutation), self.assertRaises(Rejected):
                verify(objects.__getitem__, REPO, TIP, BASE, mark_verified=self.fail)

    def test_signed_first_parent_required(self):
        for mutation in ("unsigned", "wrong-fork", "cycle"):
            objects, _ = fixture()
            mid = objects[f"{PREFIX}/commits/{MID}"]
            if mutation == "unsigned":
                mid["verification"]["verified"] = False
            else:
                mid["parents"] = [] if mutation == "wrong-fork" else [{"sha": TIP}]
            with self.subTest(mutation=mutation), self.assertRaises(Rejected):
                verify(objects.__getitem__, REPO, TIP, BASE, mark_verified=self.fail)

    def test_public_base_includes_root_signature(self):
        objects, digest = fixture()
        self.assertEqual(verify(objects.__getitem__, REPO, TIP, None), digest)
        objects[f"{PREFIX}/commits/{BASE}"]["verification"]["verified"] = False
        with self.assertRaises(Rejected):
            verify(objects.__getitem__, REPO, TIP, None)

    def test_verified_cache_only_shortens_ancestry(self):
        objects, expected = fixture()
        del objects[f"{PREFIX}/commits/{MID}"]
        self.assertEqual(verify(objects.__getitem__, REPO, TIP, BASE, is_verified=lambda h: h == MID),
                         expected)
        tree = next(iter(objects.values()))
        tree["truncated"] = True
        with self.assertRaises(Rejected):
            verify(objects.__getitem__, REPO, TIP, BASE, is_verified=lambda h: True)


if __name__ == "__main__":
    unittest.main()
