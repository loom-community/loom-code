import json, subprocess, sys, tempfile, unittest
from pathlib import Path
SCRIPT = Path(__file__).with_name("release_dry_run.py")
class ReleaseDryRunTests(unittest.TestCase):
    def test_matrix_is_publish_free(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "out"
            subprocess.run([sys.executable, str(SCRIPT), "--output", str(output)], check=True, capture_output=True, text=True)
            manifest = json.loads((output / "SHA256SUMS.json").read_text())
            self.assertFalse(manifest["tag_created"]); self.assertFalse(manifest["published"])
            self.assertEqual({a["platform"] for a in manifest["artifacts"]}, {"darwin-arm64", "linux-x64"})
            self.assertTrue(all(a["sha256"] is None for a in manifest["artifacts"]))
if __name__ == "__main__": unittest.main()
