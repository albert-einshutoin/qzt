# Grouped QZI and repeated search

Local development build after pre.8, macOS arm64, Rust 1.96.0. These are
generated workloads. They do not establish production performance, independent
user validation or the absence of further matches. No public release was used.
Search used Unicode scalar trigrams, default budgets and the same QZT for both layouts.

## Index size and admission

Each source includes a 42-byte marker suffix. Each build ran once. Sizes
include the QZI envelope. In all four refusals the first disallowed posting
was 8,000,001. Each successful index returned hit counts 1, 1, 0, 1 for
the four queries below, with no cap or incomplete reason. The first and last
queries matched at the expected offsets.

| Input before suffix | QZI bytes, one line | QZI bytes, 64 KiB groups |
| --- | ---: | ---: |
| C2 logs, 1 MiB | 1,174,409 | 34,652 |
| C2 logs, 10 MiB | posting limit | 254,072 |
| C2 logs, 100 MiB | posting limit | 2,416,503 |
| C4 code, 1 MiB | 1,809,415 | 31,250 |
| C4 code, 10 MiB | posting limit | 223,343 |
| C4 code, 100 MiB | posting limit | 2,121,577 |

A separate streaming probe repeated the first 1 MiB of C2 1,024 times
and appended the suffix once. With 512 KiB groups the 1,073,741,866-byte
source produced a 3,369,702-byte QZI in 98.5 seconds. The same four
queries with `--context 1` returned the expected counts. The first hit
started at byte 1,073,741,825. Repetition favors grouping. High-cardinality
inputs can still exceed the dictionary limits. A larger group can cost
more verification bytes, and frequent terms can reach the decode caps.

## Reuse within a CLI invocation

Median wall time in milliseconds for four queries, including process
startup, opening and checking the files, and parsing output with Python.
One warm-up pair, then 11 pairs in alternating order with the OS cache
left intact. All report fields other than `query_time_ms` were compared.
This measures repeated invocation cost. Cold-open latency was not isolated.

| Input, 64 KiB groups | Four processes | One process |
| --- | ---: | ---: |
| C2 logs, 100 MiB | 33.91 | 15.07 |
| C4 code, 100 MiB | 34.90 | 16.26 |

## Reproduction

Use a fresh temporary directory. The generator takes four lines on stdin.
Replace `C2` with `C4` and `104857600` with `1048576` or `10485760` for the
other rows. For the per-line control omit `--block-bytes 64KiB`.

```sh
cargo build --release --locked --bin qzt
QZT="${CARGO_TARGET_DIR:-target}/release/qzt"
work=$(mktemp -d)
rustc --edition 2024 -O scripts/index-build-budget-corpus.rs -o "$work/generate"
printf '%s\n' C2 104857600 295 "$work/input" | "$work/generate"
"$QZT" pack "$work/input" -o "$work/data.qzt"
"$QZT" sidecar-rebuild "$work/data.qzt" --index ngram --ngram 3 \
  --block-bytes 64KiB -o "$work/data.qzi"
wc -c "$work/data.qzi"
python3 - "$QZT" "$work" <<'PY'
import sys
import json, time, statistics, subprocess
from pathlib import Path
bin=Path(sys.argv[1]).resolve()
src=Path(sys.argv[2])/'data.qzt'
index=Path(sys.argv[2])/'data.qzi'
qs=['qztpre6needleunique','東京pre6唯一😀','qztpre6absentunique','\nqztpre6needleunique']
def measure(batch):
    commands=[qs] if batch else [[q] for q in qs]
    start=time.perf_counter_ns()
    out=[]
    for queries in commands:
        flags=[arg for q in queries[1:] for arg in ('--query',q)]
        raw=subprocess.run([bin,'search',src,queries[0],'--sidecar',index,'--format','json',*flags],capture_output=True,check=True,timeout=15)
        assert not raw.stderr
        out.extend(json.loads(line) for line in raw.stdout.splitlines())
    elapsed=(time.perf_counter_ns()-start)/1e6
    for obj in out: del obj['metrics']['query_time_ms']
    assert [row['metrics']['query'] for row in out]==qs
    assert [len(row['hits']) for row in out]==[1,1,0,1]
    assert all(not(row['capped'] or row['incomplete_reason']) for row in out)
    return out,elapsed
elapsed=[[],[]]
for iteration in range(12):
    reports=[]
    for batch in [0,1] if iteration%2==0 else [1,0]:
        rows,ms=measure(batch)
        reports.append(rows)
        if iteration: elapsed[batch].append(ms)
    assert reports[0]==reports[1]
print([round(statistics.median(v),2) for v in elapsed])
PY
```

For the 1 GiB probe use the same temporary directory and generator.
Search `large.qzt` with `large.qzi` and the same four queries, adding
`--context 1`.

```sh
printf '%s\n' C2 1048576 295 "$work/seed" | "$work/generate"
python3 - "$work/seed" <<'PY' | "$QZT" pack - -o "$work/large.qzt"
import sys
from pathlib import Path
data = Path(sys.argv[1]).read_bytes()
assert len(data) == 1048576 + 42
for _ in range(1024):
    sys.stdout.buffer.write(data[:1048576])
sys.stdout.buffer.write(data[1048576:])
PY
"$QZT" sidecar-rebuild "$work/large.qzt" --index ngram --ngram 3 \
  --block-bytes 512KiB -o "$work/large.qzi"
```
