import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("release_dry_run.py")


class ReleaseDryRunTests(unittest.TestCase):
    def test_matrix_is_publish_free_and_hash_honest(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "out"
            subprocess.run([sys.executable, str(SCRIPT),
                            "--output", str(output)],
                           check=True, capture_output=True, text=True)
            manifest = json.loads((output / "release-manifest.json")
                                  .read_text())
            self.assertFalse(manifest["tag_created"])
            self.assertFalse(manifest["published"])
            by_platform = {a["platform"]: a for a in manifest["artifacts"]}
            self.assertEqual(set(by_platform),
                             {"darwin-arm64", "linux-x64"})
            for artifact in manifest["artifacts"]:
                # A null hash is not evidence: unbuilt artifacts carry an
                # explicit status and no sha256 field at all.
                self.assertNotIn(None, artifact.values())
                if artifact["status"] == "built":
                    self.assertEqual(len(artifact["sha256"]), 64)
                else:
                    self.assertNotIn("sha256", artifact)
            self.assertIn(by_platform["darwin-arm64"]["status"],
                          {"built", "pending_ci"})


if __name__ == "__main__":
    unittest.main()
