import json
import importlib.util
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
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

    def test_build_labels_the_actual_host_platform(self):
        spec = importlib.util.spec_from_file_location("release_dry_run", SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        for system, machine, built, other in [
            ("Darwin", "arm64", "darwin-arm64", "linux-x64"),
            ("Linux", "x86_64", "linux-x64", "darwin-arm64"),
        ]:
            with self.subTest(system=system), tempfile.TemporaryDirectory() as directory:
                repo = Path(directory) / "repo"
                repo.mkdir()
                output = Path(directory) / "out"

                def fake_run(command, **kwargs):
                    if command[0] == "cargo":
                        binary = repo / "target" / "release" / "loom-code"
                        binary.parent.mkdir(parents=True, exist_ok=True)
                        binary.write_bytes(b"host binary")
                    return subprocess.CompletedProcess(command, 0, stdout="fake-head\n", stderr="")

                argv = ["release_dry_run.py", "--repo", str(repo),
                        "--output", str(output), "--build"]
                with mock.patch.object(module.subprocess, "run", side_effect=fake_run), \
                        mock.patch.object(sys, "argv", argv), \
                        mock.patch("platform.system", return_value=system), \
                        mock.patch("platform.machine", return_value=machine):
                    self.assertEqual(module.main(), 0)
                manifest = json.loads((output / "release-manifest.json").read_text())
                by_platform = {a["platform"]: a for a in manifest["artifacts"]}
                self.assertEqual(by_platform[built]["status"], "built")
                self.assertEqual(len(by_platform[built]["sha256"]), 64)
                self.assertNotIn("sha256", by_platform[other])
                self.assertFalse(manifest["published"])

    def test_build_rejects_unsupported_host_without_manifest(self):
        spec = importlib.util.spec_from_file_location("release_dry_run", SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory) / "repo"
            repo.mkdir()
            output = Path(directory) / "out"
            argv = ["release_dry_run.py", "--repo", str(repo),
                    "--output", str(output), "--build"]
            with mock.patch.object(sys, "argv", argv), \
                    mock.patch("platform.system", return_value="Windows"), \
                    mock.patch("platform.machine", return_value="AMD64"):
                with self.assertRaises(SystemExit) as error:
                    module.main()
            self.assertEqual(error.exception.code, 2)
            self.assertFalse((output / "release-manifest.json").exists())


if __name__ == "__main__":
    unittest.main()
