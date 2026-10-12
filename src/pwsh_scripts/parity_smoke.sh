#!/usr/bin/env bash
# --info parity: drop the build/usage sections (intentionally divergent: Rust build
# instructions + jpws-rs name), normalize the program name, rstrip; rest must match.
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
CPP="$ROOT/src/jpws"
RS="$ROOT/rust_port/target/release/jpws-rs"
for b in "$CPP" "$RS"; do [[ -x "$b" ]] || { echo "missing $b"; exit 1; }; done

norm(){ python3 -c '
import sys
text = sys.stdin.read().replace("jpws-rs", "jpws")
lines = [l.rstrip() for l in text.split("\n")]
out, skipping = [], False
for l in lines:
    # Drop everything from the build-section header to (incl.) the usage lines:
    if "Compile & run (Linux)" in l or "Build & install (Linux)" in l:
        skipping = True
        continue
    if skipping:
        if l.startswith("Share your"):
            skipping = False
        else:
            continue
    out.append(l)
while out and out[-1] == "": out.pop()
sys.stdout.write("\n".join(out))'
}

if diff <("$CPP" --info | norm) <("$RS" --info | norm); then
  echo "--INFO PARITY PASSED"
else
  echo "--INFO PARITY FAILED"; exit 1
fi
