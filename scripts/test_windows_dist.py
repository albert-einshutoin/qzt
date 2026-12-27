"""Windows dist packaging must preserve payloads and reject stale inputs."""

import hashlib
import json
import os
import subprocess
import tempfile
import unittest
import zipfile
from contextlib import chdir
from pathlib import Path

from windows_dist import ARCHIVE, MEMBERS, canonicalize


class WindowsDistTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.enterContext(chdir(tmp.name))
        self.archive = Path("target/distrib") / ARCHIVE
        self.archive.parent.mkdir(parents=True)
        self.sidecar = self.archive.with_suffix(".zip.sha256")
        self.manifest = Path("manifest.json")

    def build(self, names=MEMBERS, year=2025):
        with zipfile.ZipFile(self.archive, "w") as archive:
            for name in names:
                archive.writestr(zipfile.ZipInfo(name, (year, 1, 2, 3, 4, 6)), name.encode())
        digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        self.sidecar.write_text(f"{digest} *{ARCHIVE}\n\n")
        artifact = {"checksum": self.sidecar.name, "checksums": {"sha256": digest}}
        self.manifest.write_text(json.dumps({"artifacts": {ARCHIVE: artifact, "other": {}}}))

    def test_time_and_order_do_not_change_upload_bytes_or_checksums(self):
        results = []
        for names, year in ((MEMBERS, 2025), (reversed(MEMBERS), 2026)):
            self.build(names, year)
            canonicalize(self.manifest)
            results.append(self.archive.read_bytes())
            with zipfile.ZipFile(self.archive) as archive:
                self.assertEqual({n: archive.read(n) for n in archive.namelist()},
                                 {n: n.encode() for n in MEMBERS})
            digest = hashlib.sha256(results[-1]).hexdigest()
            artifacts = json.loads(self.manifest.read_text())["artifacts"]
            self.assertEqual(artifacts[ARCHIVE]["checksums"], {"sha256": digest})
            self.assertEqual(artifacts["other"], {})
            self.assertEqual(self.sidecar.read_bytes(), f"{digest} *{ARCHIVE}\n".encode())
        self.assertEqual(results[0], results[1])

    def test_rejects_bad_inputs_before_rewriting(self):
        for case in ("sidecar", "manifest", "member"):
            with self.subTest(case=case):
                self.build((*MEMBERS, "../extra") if case == "member" else MEMBERS)
                if case == "sidecar":
                    self.sidecar.write_text("stale")
                if case == "manifest":
                    self.manifest.write_text(self.manifest.read_text().replace("sha256\":", "sha1\":"))
                before = self.archive.read_bytes()
                with self.assertRaises(ValueError):
                    canonicalize(self.manifest)
                self.assertEqual(before, self.archive.read_bytes())

    def test_windows_wrapper_rejects_missing_or_overridden_flags(self):
        wrapper = Path(__file__).resolve().with_name("release-workflow-build.sh")
        for flags, encoded in (("", {}), ("-Clink-arg=/Brepro", {"CARGO_ENCODED_RUSTFLAGS": ""})):
            result = subprocess.run([wrapper, "build", "--target=x86_64-pc-windows-msvc"],
                                    env={"PATH": os.environ["PATH"], "RUSTFLAGS": flags, **encoded},
                                    capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("expected deterministic MSVC linker flags", result.stderr)
