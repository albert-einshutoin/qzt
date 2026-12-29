"""Bounded macOS benchmark. Only aggregate metrics leave the temporary directory."""

import argparse
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import tempfile

QZT = "22ca3e0f1096c89693300dd8be9c3a7653331ee859a445d7b000fc70b6dadbf1"
RAW = "a945452eb8dc4b9b0f31ebdb36786f25eb1373fd8f1f3b7cde0089c511c8309b"
SIZE = 1_181_167_547


def sample(data, point, radius):
    left, right = point - radius, point + radius
    while data[left] & 192 == 128:
        left -= 1
    while data[right] & 192 == 128:
        right += 1
    return data[left:right].decode("utf-8")


def oracle(stream, boundary, work):
    digest = hashlib.sha256()
    total = 0
    tail = b""
    with ExitStack() as stack:
        while chunk := stream.read(8 << 20):
            digest.update(chunk)
            if not total:
                queries = {
                    "common": "the",
                    "rare": sample(chunk, 123456, 24),
                    "absent": "\U0010ffffQZT\U0010ffff",
                    "block": sample(chunk, 65536, 10),
                    "chunk": sample(chunk, boundary, 11),
                    "newline": sample(chunk, chunk.index(b"\n", 1000), 9),
                }
                needles = [q.encode() for q in queries.values()]
                outputs = [stack.enter_context((work / str(i)).open("xb")) for i in range(len(queries))]
            data = tail + chunk
            for term, out in zip(needles, outputs, strict=True):
                # Own matches by end byte, including overlaps across buffers.
                pos = max(0, len(tail) + 1 - len(term))
                while (pos := data.find(term, pos)) != -1:
                    out.write(struct.pack("<Q", total - len(tail) + pos))
                    pos += 1
            total += len(chunk)
            tail = data[-255:]
    if total != SIZE or digest.hexdigest() != RAW:
        raise ValueError("original identity mismatch")
    return queries


def measure(mode, source, work, queries=None):
    command = ["/usr/bin/time", "-l", "target/release/examples/disk_qzi"]
    request = [mode, str(source), str(work), QZT, queries or []]
    run = subprocess.run(command, input=json.dumps(request), capture_output=True, text=True)
    if run.returncode:
        raise RuntimeError(run.stderr)
    result = json.loads(run.stdout)
    result["peak_rss_bytes"] = int(re.search(r"(\d+)\s+maximum resident set size", run.stderr)[1])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    if args.report.exists():
        raise FileExistsError(args.report)
    with tempfile.TemporaryDirectory(dir=args.report.parent.parent) as tmp:
        work = Path(tmp)
        build = measure("build", args.source, work)
        print(json.dumps(build), flush=True)
        with subprocess.Popen(["target/release/qzt", "export", args.source], stdout=subprocess.PIPE) as proc:
            queries = oracle(proc.stdout, build["first_boundary"], work)
        if proc.returncode:
            raise RuntimeError("streaming export failed")
        result = measure("query", args.source, work, list(queries.values()))
        for name, row in zip(queries, result["queries"], strict=True):
            row["case"] = name
            if (row["hits"] == 0) != (name == "absent") or (name == "rare" and row["hits"] != 1):
                raise ValueError("unexpected occurrence count")
            for kind in ["posting", "candidate", "verified"]:
                times = sorted(row[kind + "_us"])
                row[kind + "_median_us"] = times[len(times) // 2]
                row[kind + "_p95_us"] = times[(len(times) * 95 - 1) // 100]
            print(name, row["hits"], row["candidate_count"], row["candidate_median_us"], row["verified_median_us"])
        with args.report.open("x") as output:
            json.dump(dict(build=build, original_sha256=RAW, **result), output, indent=2)
            output.write("\n")


if __name__ == "__main__":
    main()
