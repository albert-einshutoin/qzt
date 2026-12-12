#!/usr/bin/env bash
# Downloads the eight LogHub 2k samples used by the reference benchmark into
# DEST (a new or empty directory) and checks every file's SHA-256.
#
# The reference README fetches from loghub `master`; this pins the commit that
# was current when the comparison was recorded so the bytes cannot drift.
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 DEST" >&2
  exit 2
fi
dest=$1
if [ -e "$dest" ] && [ -n "$(ls -A "$dest")" ]; then
  echo "DEST must be new or empty" >&2
  exit 2
fi
mkdir -p "$dest"

commit=dd61d0952749ee7963bde24220d1be5ede023033
expected="c7efa3eb686e3a96bd2f8f4457b2a7887e9cf2f3649327f1b4e87af841363ce8  Apache_2k.log
2a819ea540909db682005c9cf948387a40729b5c2e9f19d430e29ce704825496  BGL_2k.log
7c967000980c086ed55fa6544ba4f05fe66d44622795e890c68caf8bbb635035  HDFS_2k.log
9ecaeb807d50d5fb5a20982ea66f1c8d32545259a51ce7456c1ab78db0509732  Hadoop_2k.log
b3e20bc1afe732ab1bf3ed1de4bf9c809e4194e02f7dea911d918e5342e8e173  Linux_2k.log
1e4912727fa88245113d41b16a0cd25ceadba7f931e1c406542885b91254264f  OpenSSH_2k.log
2e8b9a37fc5c238253e0b8e18a8bd5e489671def91767ae1192d28c8e1f95901  Spark_2k.log
e40e0af5ef9eb6e4097200f260b9d1f626b3676f861a432e87977242e75543d8  Zookeeper_2k.log"

for system in Apache HDFS Linux OpenSSH Spark Zookeeper Hadoop BGL; do
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 \
    --output "$dest/${system}_2k.log" \
    "https://raw.githubusercontent.com/logpai/loghub/$commit/$system/${system}_2k.log"
done

# Prefer shasum: macOS ships a BSD sha256sum that cannot read a list from stdin.
if command -v shasum >/dev/null 2>&1; then
  checker=(shasum -a 256 -c)
else
  checker=(sha256sum -c)
fi
(cd "$dest" && printf '%s\n' "$expected" | "${checker[@]}")
