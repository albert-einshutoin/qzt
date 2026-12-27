#!/usr/bin/env python3
"""Verify unpublished cargo-dist artifacts against an explicit expected tag."""

import argparse
import hashlib
import json
import os
import platform
import re
import stat
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path, PurePosixPath


TARGETS = {
    "aarch64-apple-darwin": ("Darwin", "arm64"),
    "x86_64-apple-darwin": ("Darwin", "x86_64"),
    "x86_64-unknown-linux-gnu": ("Linux", "x86_64"),
    "x86_64-pc-windows-msvc": ("Windows", "AMD64"),
}
SOURCE = b"alpha\nbeta\nerror gamma\nerror delta\n"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def expected_version(tag):
    require(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+-pre\.[0-9]+", tag) is not None,
            "expected tag must be an explicit prerelease version")
    return f"qzt {tag[1:]}"


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def command(binary, cwd, *args, exit_code=0):
    result = subprocess.run(
        [str(binary), *args], cwd=cwd, capture_output=True, timeout=30, check=False
    )
    require(
        result.returncode == exit_code,
        f"{args}: exit {result.returncode}, expected {exit_code}; stderr={result.stderr!r}",
    )
    return result.stdout, result.stderr


def checksum_matches(archive, sidecar):
    fields = sidecar.read_text(encoding="ascii").strip().split(maxsplit=1)
    require(len(fields) == 2, f"malformed checksum sidecar: {sidecar}")
    expected, name = fields
    require(re.fullmatch(r"[0-9a-f]{64}", expected), "invalid SHA-256 sidecar value")
    require(name.lstrip("*") == archive.name, "checksum sidecar names another archive")
    actual = sha256(archive)
    require(actual == expected, f"archive SHA-256 mismatch: {archive}")
    return actual


def check_manifest(path, expected_artifacts, expected_tag):
    manifest = json.loads(path.read_text(encoding="utf-8"))
    require(manifest["announcement_tag"] == expected_tag, "dist manifest has wrong tag")
    require(manifest["announcement_is_prerelease"] is True,
            "dist manifest is not a prerelease")
    require(manifest["dist_version"] == "0.31.0", "dist manifest has wrong version")
    require(set(manifest["artifacts"]) == set(expected_artifacts),
            "dist manifest has unexpected artifacts")
    return manifest


def check_source_archive_version(path, expected_tag):
    version = expected_tag[1:]
    with tarfile.open(path, "r:gz") as source:
        matches = [member for member in source.getmembers()
                   if member.name == f"qzt-{version}/Cargo.toml"]
        require(len(matches) == 1 and matches[0].isfile(),
                "source archive contains the wrong package version")
        manifest = source.extractfile(matches[0])
        require(manifest is not None and
                tomllib.loads(manifest.read().decode("utf-8"))["package"]["version"] == version,
                "source archive contains the wrong package version")


def check_source_archive_commit(path, expected_tag, source_sha):
    """Compare every packaged file to the selected Git tree, including executable bits."""
    require(subprocess.check_output(["git", "rev-parse", "--show-object-format"],
                                    text=True).strip() == "sha1", "unsupported Git object format")
    listing = subprocess.check_output(["git", "ls-tree", "-r", "-z", source_sha])
    expected = {}
    for entry in listing.rstrip(b"\0").split(b"\0"):
        metadata, name = entry.split(b"\t", 1)
        mode, kind, object_id = metadata.split()
        require(kind == b"blob" and mode in (b"100644", b"100755"),
                "source tree contains an unsupported entry")
        expected[name.decode("utf-8")] = (mode, object_id.decode("ascii"))
    actual = {}
    prefix = f"qzt-{expected_tag[1:]}/"
    with tarfile.open(path, "r:gz") as source:
        for member in source.getmembers():
            if member.isdir():
                continue
            require(member.isfile() and member.name.startswith(prefix),
                    "source archive contains an unsafe entry")
            name = member.name[len(prefix):]
            require(name and name == PurePosixPath(name).as_posix() and
                    name not in actual and name in expected and
                    all(part not in ("", ".", "..") for part in PurePosixPath(name).parts),
                    "source archive file set differs from source commit")
            content = source.extractfile(member).read()
            object_id = hashlib.sha1(b"blob " + str(len(content)).encode() + b"\0" + content).hexdigest()
            mode, selected_id = expected[name]
            require(object_id == selected_id and bool(member.mode & 0o111) == (mode == b"100755"),
                    f"source archive differs from source commit: {name}")
            actual[name] = object_id
    require(actual.keys() == expected.keys(), "source archive file set differs from source commit")


def check_installer_tag(content, expected_tag):
    tags = set(re.findall(r"/releases/download/([^/\s\"'`]+)", content))
    require(tags == {expected_tag}, "installer targets wrong version")


def extract_archive(archive, destination, target):
    root = f"qzt-{target}"

    def safe_name(name):
        parts = PurePosixPath(name).parts
        require(parts and parts[0] == root and ".." not in parts, f"unsafe archive path: {name}")

    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as zipped:
            names = [member.filename for member in zipped.infolist()]
            require(set(names) == {"qzt.exe", "README.md", "CHANGELOG.md",
                                   "LICENSE-APACHE", "LICENSE-MIT"} and len(names) == 5,
                    f"unexpected Windows archive contents: {names}")
            zipped.extractall(destination)
    else:
        with tarfile.open(archive, "r:xz") as tarred:
            for member in tarred.getmembers():
                safe_name(member.name)
                require(member.isfile() or member.isdir(), "archive contains a link or special file")
            tarred.extractall(destination, filter="data")

    binary = (destination / "qzt.exe" if target.endswith("windows-msvc")
              else destination / root / "qzt")
    require(binary.is_file(), f"archive does not contain its expected binary: {binary}")
    return binary.resolve()


def smoke_repeated_keys(binary, work):
    source = b"echo echo echo\r\necho echo\n"
    positions = [0, 5, 10, 16, 21]
    (work / "repeated.log").write_bytes(source)
    command(binary, work, "pack", "repeated.log", "-o", "repeated.qzt")
    for kind in ("token", "ngram"):
        sidecar = f"repeated-{kind}.qzi"
        options = ("--ngram", "3") if kind == "ngram" else ()
        command(binary, work, "sidecar-rebuild", "repeated.qzt", "-o", sidecar,
                "--index", kind, *options)
        inspected = json.loads(command(binary, work, "inspect-sidecar", "repeated.qzt",
                                       "--sidecar", sidecar, "--format", "json")[0])
        require(inspected["index_type"] == kind and inspected["complete"],
                f"repeated {kind} sidecar is incomplete")
        report = json.loads(command(binary, work, "search", "repeated.qzt", "echo",
                                    "--sidecar", sidecar, "--format", "json")[0])
        hits = report["hits"]
        require([hit["logical_offset"] for hit in hits] == positions and
                all(hit["byte_length"] == 4 and hit["source"] == "verified_original_bytes" and
                    source[hit["logical_offset"]:hit["logical_offset"] + 4] == b"echo"
                    for hit in hits), f"repeated {kind} search differs from source")
    return "passed"


def check_posting_limit(tag, out, err):
    require(not out, "posting hard error became a report")
    # Released previews through pre.8 used text even for JSON queries.
    if re.fullmatch(r"v0\.1\.0-pre\.[2-8]", tag):
        require(b"resource limit" in err, "missing historical posting limit error")
        return
    # The fixture has two one-byte posting IDs for "error".
    detail = json.loads(err)
    require(detail == {"error": "resource_limit_exceeded", "phase": "posting_read",
                       "limit": "max_posting_bytes", "configured": 0, "requested": 2}
            and type(detail["configured"]) is int and type(detail["requested"]) is int,
            "wrong posting limit diagnostic")


def smoke(binary, work, vectors_dir, target, expected_tag):
    require(command(binary, work, "--version")[0].strip() == expected_version(expected_tag).encode(),
            "wrong binary version")
    (work / "app.log").write_bytes(SOURCE)
    command(binary, work, "pack", "app.log", "-o", "app.qzt")
    container = work / "app.qzt"
    container_bytes = container.read_bytes()

    info = json.loads(command(binary, work, "info", "app.qzt", "--format", "json")[0])
    require((info["format"], info["original_size"], info["line_count"], info["chunk_count"]) ==
            ("qzt-0.1", len(SOURCE), 4, 1), "incorrect packed metadata")
    require(command(binary, work, "range", "app.qzt", "--lines", "2:2")[0] == b"beta\n", "wrong range")

    command(binary, work, "sidecar-rebuild", "app.qzt", "-o", "app.qzi")
    sidecar = json.loads(command(binary, work, "inspect-sidecar", "app.qzt", "--sidecar", "app.qzi", "--format", "json")[0])
    require(sidecar["index_type"] == "token" and sidecar["complete"] and
            sidecar["source_size_bytes"] == len(SOURCE) and sidecar["granule_count"] == 4,
            "incorrect inspected sidecar")
    search_args = ("search", "app.qzt", "error", "--sidecar", "app.qzi")
    full = json.loads(command(binary, work, *search_args, "--format", "json")[0])
    hits = full["hits"]
    require([(hit["logical_offset"], hit["byte_length"], hit["source"])
             for hit in hits] == [(11, 5, "verified_original_bytes"),
                                  (23, 5, "verified_original_bytes")], "incorrect search hits")
    require(all(SOURCE[hit["logical_offset"]:hit["logical_offset"] + hit["byte_length"]] == b"error"
                for hit in hits), "search hit does not identify the original bytes")
    require(full["capped"] is False and full["stop_reason"] is None and
            full["index_complete_declared"] is True and
            full["index_coverage_verified"] is False and full["incomplete_reason"] is None,
            "incorrect full search coverage declaration")
    require(full["metrics"]["physical_decoded_bytes"] == len(SOURCE) and
            full["metrics"]["physical_decoded_chunks"] == 1 and
            full["metrics"]["verified_matches"] == 2, "incorrect physical search work")
    capped = json.loads(command(binary, work, *search_args, "--max-results", "1", "--format", "json")[0])
    require(capped["capped"] is True and capped["stop_reason"] == "max_search_results" and
            len(capped["hits"]) == 1 and capped["hits"][0]["logical_offset"] == 11 and
            capped["index_coverage_verified"] is False, "incorrect verified partial result")
    out, err = command(binary, work, *search_args, "--max-posting-bytes", "0", "--format", "json", exit_code=1)
    check_posting_limit(expected_tag, out, err)

    verified = json.loads(command(binary, work, "verify", "app.qzt", "--deep", "--format", "json")[0])
    require(verified["ok"] is True and verified["level"] == "deep" and
            verified["checked_chunks"] == verified["compressed_checksum_chunks"] ==
            verified["decoded_chunks"] == 1 and verified["decoded_bytes"] == len(SOURCE) and
            verified["original_checksum_verified"] is True and
            verified["container_checksum_status"] == "verified", "incorrect deep verification")
    attested = command(binary, work, "attest", "app.qzt")[0]
    require(attested == command(binary, work, "attest", "app.qzt")[0], "attestation bytes changed on retry")
    attestation = json.loads(attested)
    require(attestation["attestation_schema"] == "qzt-attestation-v1" and
            attestation["format"] == "qzt-0.1" and
            attestation["verify"]["decoded_bytes"] == len(SOURCE) and
            attestation["verify"]["original_checksum_verified"] is True,
            "incorrect canonical attestation")
    command(binary, work, "export", "app.qzt", "-o", "restored.log")
    require((work / "restored.log").read_bytes() == SOURCE, "export changed original bytes")

    before = {path.name for path in work.iterdir()}
    out, err = command(binary, work, "export", "app.qzt", "-o", "app.qzt", exit_code=1)
    require(not out and b"same file" in err and container.read_bytes() == container_bytes,
            "self-overwrite damaged input or lacked a clear error")
    require({path.name for path in work.iterdir()} == before, "self-overwrite left a temporary file")
    corrupted = container_bytes[:-1]
    (work / "corrupt.qzt").write_bytes(corrupted)
    (work / "existing.log").write_bytes(b"existing-output")
    before = {path.name for path in work.iterdir()}
    out, _ = command(binary, work, "export", "corrupt.qzt", "-o", "existing.log", exit_code=1)
    require(not out and (work / "corrupt.qzt").read_bytes() == corrupted and
            (work / "existing.log").read_bytes() == b"existing-output", "failed export lost data")
    require({path.name for path in work.iterdir()} == before, "failed export left a temporary file")

    for name, expected in (("valid_c1", b"alpha\nbeta\n"), ("valid_crlf", b"a\r\nb\r\n")):
        vector = bytes.fromhex((vectors_dir / f"{name}.qzt.hex").read_text(encoding="ascii").strip())
        (work / f"{name}.qzt").write_bytes(vector)
        report = json.loads(command(binary, work, "verify", f"{name}.qzt", "--deep", "--format", "json")[0])
        require(report["ok"] is True and report["original_checksum_verified"] is True,
                f"valid v0.1 vector rejected: {name}")
        command(binary, work, "export", f"{name}.qzt", "-o", f"{name}.txt")
        require((work / f"{name}.txt").read_bytes() == expected, f"vector bytes changed: {name}")

    readonly = "passed" if target.endswith("windows-msvc") else "not applicable outside Windows"
    if target.endswith("windows-msvc"):
        path = work / "readonly.log"
        path.write_bytes(b"readonly-existing")
        path.chmod(stat.S_IREAD)
        try:
            attributes = path.stat().st_file_attributes
            require(attributes & stat.FILE_ATTRIBUTE_READONLY, "Windows readonly attribute was not set")
            before = {item.name for item in work.iterdir()}
            out, err = command(binary, work, "export", "app.qzt", "-o", "readonly.log", exit_code=1)
            require(not out and b"read-only" in err.lower() and
                    path.read_bytes() == b"readonly-existing" and
                    path.stat().st_file_attributes == attributes,
                    "readonly output was changed or not diagnosed")
            require({item.name for item in work.iterdir()} == before, "readonly rejection created a temporary file")
        finally:
            path.chmod(stat.S_IWRITE | stat.S_IREAD)
        command(binary, work, "export", "app.qzt", "-o", "readonly.log")
        require(path.read_bytes() == SOURCE, "writable replacement failed after readonly rejection")
    else:
        (work / "existing.log").write_bytes(b"replace-me")
        command(binary, work, "export", "app.qzt", "-o", "existing.log")
        require((work / "existing.log").read_bytes() == SOURCE, "writable replacement failed")

    require((work / "app.log").read_bytes() == SOURCE and container.read_bytes() == container_bytes,
            "smoke changed its source input")
    repeated = work / "repeated"
    repeated.mkdir()
    repeated_result = smoke_repeated_keys(binary, repeated)
    return {"normal_tour": "passed", "result_cap": "passed", "hard_error": "passed",
            "self_overwrite": "passed", "failed_export_preservation": "passed",
            "v0_1_vectors": ["valid_c1", "valid_crlf"], "readonly": readonly,
            "repeated_token_ngram": repeated_result}


def run_smoke(binary, work, vectors_dir, target, tag, profile="preview-legacy"):
    if profile == "preview-legacy":
        return smoke(binary, work, vectors_dir, target, tag)
    require(profile == "public-workflow-v1", "unsupported smoke profile")
    import importlib.util
    spec = importlib.util.spec_from_file_location(
        "public_workflow", Path(__file__).with_name("verify-public-workflow.py"))
    workflow = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(workflow)
    return workflow.verify(binary.resolve(), sha256(binary), tag, target, vectors_dir)


def local(args):
    expected_os, expected_arch = TARGETS[args.target]
    require((platform.system(), platform.machine()) == (expected_os, expected_arch),
            f"target {args.target} does not match runner {platform.system()}/{platform.machine()}")
    archive = args.archive.resolve()
    require(archive.name == f"qzt-{args.target}" + (".zip" if expected_os == "Windows" else ".tar.xz"),
            "wrong target archive name")
    require(args.checksum.resolve().name == archive.name + ".sha256", "wrong checksum sidecar name")
    digest = checksum_matches(archive, args.checksum)
    check_manifest(args.manifest, (archive.name, args.checksum.name), args.expected_tag)
    with tempfile.TemporaryDirectory(prefix="qzt-candidate-") as directory:
        root = Path(directory)
        binary = extract_archive(archive, root / "extracted", args.target)
        linkage = "not applicable outside Linux"
        if expected_os == "Linux":
            dynamic = subprocess.check_output(["readelf", "-d", str(binary)], text=True)
            needed = set(re.findall(r"\(NEEDED\).*\[(.*?)\]", dynamic))
            require(needed == {"libc.so.6", "libgcc_s.so.1"},
                    f"unexpected Linux dynamic linkage: {sorted(needed)}")
            linkage = "libc.so.6 and libgcc_s.so.1 only; no dynamic libzstd"
        work = root / "smoke"
        work.mkdir()
        result = run_smoke(binary, work, args.vectors_dir.resolve(), args.target,
                           args.expected_tag, args.smoke_profile)
        binary_digest = sha256(binary)
        binary_size = binary.stat().st_size
    return {"kind": "local", "target": args.target, "archive": archive.name,
            "archive_size": archive.stat().st_size, "archive_sha256": digest,
            "checksum_sidecar_sha256": sha256(args.checksum),
            "checksum_sidecar_size": args.checksum.stat().st_size,
            "binary_sha256": binary_digest, "binary_size": binary_size,
            "binary_version": expected_version(args.expected_tag), "linux_linkage": linkage,
            "smoke": result}


def global_artifacts(args):
    root = args.distrib.resolve()
    names = ("qzt-installer.sh", "qzt-installer.ps1", "source.tar.gz",
             "source.tar.gz.sha256", "sha256.sum")
    digest = checksum_matches(root / "source.tar.gz", root / "source.tar.gz.sha256")
    archives = {"source.tar.gz"}
    for target in TARGETS:
        archives.add(f"qzt-{target}" + (".zip" if "windows" in target else ".tar.xz"))
    # cargo-dist's global manifest describes the complete release plan, while
    # upload_files contains only the files built by the global job.
    check_manifest(args.manifest, set(names) | archives |
                   {f"{name}.sha256" for name in archives},
                   args.expected_tag)
    expected_hashes = {name: checksum_matches(root / name, root / f"{name}.sha256")
                       for name in archives}
    listed = {}
    for line in (root / "sha256.sum").read_text(encoding="ascii").splitlines():
        if not line.strip():
            continue
        match = re.fullmatch(r"([0-9a-f]{64})\s+\*?([A-Za-z0-9_.-]+)", line)
        require(match is not None, f"invalid aggregate checksum line: {line!r}")
        value, name = match.groups()
        require(name not in listed and name in expected_hashes and
                value == expected_hashes[name], f"aggregate checksum differs: {name}")
        listed[name] = value
    require(set(listed) == archives, "aggregate checksum omits an archive")
    for installer in names[:2]:
        content = (root / installer).read_text(encoding="utf-8")
        check_installer_tag(content, args.expected_tag)
    shell = (root / "qzt-installer.sh").read_text(encoding="utf-8")
    windows = (root / "qzt-installer.ps1").read_text(encoding="utf-8")
    for target in TARGETS:
        archive = f"qzt-{target}" + (".zip" if "windows" in target else ".tar.xz")
        require(archive in shell, f"shell installer omits {target}")
        if "windows" in target:
            require(archive in windows, "PowerShell installer omits Windows archive")
    check_source_archive_version(root / "source.tar.gz", args.expected_tag)
    check_source_archive_commit(root / "source.tar.gz", args.expected_tag, args.source_sha)
    return {"kind": "global", "source_sha256": digest,
            "aggregate_checksum_entries": sorted(listed),
            "artifacts": {name: {"size": (root / name).stat().st_size,
                                  "sha256": sha256(root / name)} for name in names},
            "installer_download": "not run before publication"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="kind", required=True)
    for kind in ("local", "global"):
        sub = subcommands.add_parser(kind)
        sub.add_argument("--manifest", type=Path, required=True)
        sub.add_argument("--source-sha", required=True)
        sub.add_argument("--expected-tag", required=True)
        sub.add_argument("--build-env", type=Path, required=True)
        sub.add_argument("--output", type=Path, required=True)
        if kind == "local":
            sub.add_argument("--smoke-profile", choices=("preview-legacy", "public-workflow-v1"),
                             default="preview-legacy")
            sub.add_argument("--target", choices=TARGETS, required=True)
            sub.add_argument("--archive", type=Path, required=True)
            sub.add_argument("--checksum", type=Path, required=True)
            sub.add_argument("--vectors-dir", type=Path, required=True)
        else:
            sub.add_argument("--distrib", type=Path, required=True)
    args = parser.parse_args()
    expected_version(args.expected_tag)
    require(re.fullmatch(r"[0-9a-f]{40}", args.source_sha), "source SHA must be full and explicit")
    actual_sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    require(actual_sha == args.source_sha, "source SHA differs from the checked-out commit")
    require(not subprocess.check_output(["git", "status", "--porcelain"]),
            "candidate source checkout is not clean")
    build_environment = json.loads(args.build_env.read_text(encoding="utf-8"))
    require(build_environment["schema"] == "qzt-build-environment-v1" and
            build_environment["source_sha"] == args.source_sha and
            build_environment["target"] == (args.target if args.kind == "local" else "global") and
            build_environment["cargo_dist"] == "cargo-dist 0.31.0",
            "build environment does not identify this source and target")
    evidence = local(args) if args.kind == "local" else global_artifacts(args)
    evidence.update({"source_sha": args.source_sha, "verifier_sha": args.source_sha,
                     "tag": args.expected_tag,
                     "dist_version": "0.31.0",
                     "build_environment_sha256": sha256(args.build_env),
                     "build_environment": build_environment,
                     "runner": os.environ.get("RUNNER_NAME", platform.node()),
                     "os": platform.system(), "architecture": platform.machine(),
                     "artifact_retention_days": 14})
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(evidence, sort_keys=True))


if __name__ == "__main__":
    main()
