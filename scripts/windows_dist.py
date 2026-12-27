"""Make cargo-dist's Windows ZIP deterministic before the global manifest merge."""

import hashlib
import io
import json
import sys
import zipfile
from pathlib import Path


ARCHIVE = "qzt-x86_64-pc-windows-msvc.zip"
MEMBERS = ("CHANGELOG.md", "LICENSE-APACHE", "LICENSE-MIT", "README.md", "qzt.exe")


def canonicalize(manifest_path):
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    artifact = manifest["artifacts"][ARCHIVE]
    archive = Path("target/distrib") / ARCHIVE
    sidecar = archive.with_suffix(".zip.sha256")
    original = archive.read_bytes()
    digest = hashlib.sha256(original).hexdigest()
    if (artifact["checksum"] != sidecar.name or artifact["checksums"] != {"sha256": digest}
            or sidecar.read_text(encoding="ascii").strip() != f"{digest} *{ARCHIVE}"):
        raise ValueError("cargo-dist Windows archive and checksums disagree")

    # cargo-dist 0.31.0 records wall time even with SOURCE_DATE_EPOCH. Repack
    # only this flat archive, with fixed ordering and ZipInfo's 1980 epoch.
    output = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(original)) as src, zipfile.ZipFile(output, "w") as dst:
        if sorted(src.namelist()) != list(MEMBERS):
            raise ValueError("unexpected Windows ZIP members")
        for name in MEMBERS:
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (0o100755 if name == "qzt.exe" else 0o100644) << 16
            dst.writestr(entry, src.read(name), compress_type=zipfile.ZIP_DEFLATED)

    data = output.getvalue()
    digest = hashlib.sha256(data).hexdigest()
    artifact["checksums"]["sha256"] = digest
    archive.write_bytes(data)
    sidecar.write_bytes(f"{digest} *{ARCHIVE}\n".encode("ascii"))
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    canonicalize(Path(sys.argv[1]))
