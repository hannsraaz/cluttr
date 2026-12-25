"""No network or publishing credentials needed."""
import hashlib
import os
import unittest
from unittest.mock import patch

import release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.payload = b"sample MSI"
        self.digest = hashlib.sha256(self.payload).hexdigest()
        self.calls = []
        self.latest = "v0.9.0"
        self.bad_upload = False
        env = patch.dict(os.environ, GITHUB_REPOSITORY="example/cluttr")
        env.start()
        self.addCleanup(env.stop)
        mock = patch.object(release, "api", self.api)
        mock.start()
        self.addCleanup(mock.stop)

    def api(self, method, path, body=None):
        self.calls.append((method, path, body))
        if path == "releases/latest":
            return {"tag_name": self.latest}
        if path.startswith("commits/"):
            return {"sha": "abc"}
        if path == "releases":
            self.assertTrue(body["draft"])
            return {"id": 42}
        if path.startswith("releases/42/assets?name="):
            pdf = path.endswith(".pdf")
            self.assertEqual(body, release.GUIDE.read_bytes() if pdf else self.payload)
            return {"name": path.split("=")[1], "state": "uploaded",
                    "digest": "bad" if self.bad_upload and pdf else "sha256:" + hashlib.sha256(body).hexdigest()}
        self.assertEqual((method, path), ("PATCH", "releases/42"))
        return {"html_url": "mock release"}

    def test_publish_only_after_all_assets(self):
        release.publish("v0.10.0", self.payload, self.digest, "abc")
        self.assertEqual([c[1] for c in self.calls[-4:]], [
            "releases/42/assets?name=Cluttr-x64.msi",
            "releases/42/assets?name=Cluttr-0.10.0-x64.msi",
            "releases/42/assets?name=Cluttr-User-Guide.pdf", "releases/42"])
        self.assertEqual(self.calls[-1][2], {"draft": False, "make_latest": "true"})

    def test_reject_rollback_moved_tag_and_bad_hash(self):
        for tag, sha, digest in [("v0.8.1", "abc", self.digest), ("v0.9.0", "abc", self.digest),
                                 ("v1.0.0", "moved", self.digest), ("v1.0.0", "abc", "wrong")]:
            with self.assertRaises(ValueError):
                release.publish(tag, self.payload, digest, sha)
        self.assertTrue(all(c[0] == "GET" for c in self.calls))

    def test_upload_failure_leaves_draft(self):
        self.bad_upload = True
        with self.assertRaises(RuntimeError):
            release.publish("v1.0.0", self.payload, self.digest, "abc")
        self.assertNotIn("PATCH", [c[0] for c in self.calls])

    def test_tag_matches_workspace(self):
        with patch.dict(os.environ, GITHUB_REF_TYPE="branch"):
            version = release.check_version()
        with patch.dict(os.environ, GITHUB_REF_TYPE="tag", GITHUB_REF_NAME="v" + version):
            self.assertEqual(release.check_version(), version)
            for suffix in (".1", "-beta", "0"):
                with patch.dict(os.environ, GITHUB_REF_NAME="v" + version + suffix):
                    with self.assertRaises(ValueError):
                        release.check_version()
