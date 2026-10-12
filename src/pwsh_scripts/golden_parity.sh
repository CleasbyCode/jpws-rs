#!/usr/bin/env bash
# Golden parity: run C++ jpws and Rust jpws-rs on identical inputs; outputs must be
# BYTE-IDENTICAL (only the random output filename differs). Do NOT weaken on failure.
set -uo pipefail
#
# JPWS_CPP_BIN / JPWS_RUST_BIN override the binaries under test. By default the
# C++ binary is src/jpws (build: cd src && env -u JPWS_NATIVE bash compile_jpws.sh)
# and the Rust binary is built here with cargo.
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
CPP="${JPWS_CPP_BIN:-$ROOT/src/jpws}"
RS="${JPWS_RUST_BIN:-$ROOT/rust_port/target/release/jpws-rs}"
# Fixtures that live beside this script.
SAMPLE="$HERE/G9RVg_rWEAAZXrk.jpeg"
TEXT_SINE="$HERE/text-sine.ps1"
SCRIPTS="$ROOT/src/pwsh_scripts"
if [[ -z "${JPWS_RUST_BIN:-}" ]]; then
  ( cd "$ROOT/rust_port" && cargo build --release >/dev/null 2>&1 ) || { echo "cargo build --release failed"; exit 1; }
fi
for b in "$CPP" "$RS"; do [[ -x "$b" ]] || { echo "missing $b (build first, or set JPWS_CPP_BIN / JPWS_RUST_BIN)"; exit 1; }; done
for f in "$SAMPLE" "$TEXT_SINE" "$SCRIPTS/game_of_life.ps1" "$SCRIPTS/matrix_rain1.ps1"; do
  [[ -f "$f" ]] || { echo "missing fixture $f"; exit 1; }
done
WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
passes=0; fails=0

# Fixture covers:
cp "$SAMPLE" "$WORK/sample.jpg"
python3 - "$WORK" <<'PY'
# Covers that exercise different paths. PIL encodes differ from turbojpeg, which is
# fine: both binaries receive the SAME input bytes.
import sys
from PIL import Image
import random
work = sys.argv[1]
random.seed(7)
# 1) noisy photo-like cover (likely needs recompression: random noise often contains #>)
img = Image.new("RGB", (640, 520))
img.putdata([(random.randrange(256), random.randrange(256), random.randrange(256))
             for _ in range(640*520)])
img.save(f"{work}/noise.jpg", quality=92)
# 2) smooth gradient cover with EXIF orientation 6 (exercises tjTransform op)
img = Image.new("RGB", (800, 600))
img.putdata([(x*255//800, y*255//600, 128) for y in range(600) for x in range(800)])
exif = Image.Exif(); exif[274] = 6
img.save(f"{work}/oriented.jpg", quality=90, exif=exif)
PY

run_case(){ # tag option cover script
  local tag="$1" option="$2" cover="$3" script="$4"
  local d="$WORK/$tag"; mkdir -p "$d/cpp" "$d/rs"
  cp "$cover" "$d/cpp/c.jpg"; cp "$cover" "$d/rs/c.jpg"
  cp "$script" "$d/cpp/s.ps1"; cp "$script" "$d/rs/s.ps1"
  ( cd "$d/cpp" && "$CPP" $option c.jpg s.ps1 >log.txt 2>&1 )
  local cpp_rc=$?
  ( cd "$d/rs"  && "$RS"  $option c.jpg s.ps1 >log.txt 2>&1 )
  local rs_rc=$?
  if [[ $cpp_rc -ne 0 || $rs_rc -ne 0 ]]; then
    echo "FAIL[$tag]: exit codes cpp=$cpp_rc rs=$rs_rc"; sed 's/^/    /' "$d/cpp/log.txt" | tail -3; fails=$((fails+1)); return
  fi
  local a b
  a=$(ls "$d/cpp"/jpws_*.jpg 2>/dev/null | head -1)
  b=$(ls "$d/rs"/jpws_*.jpg  2>/dev/null | head -1)
  if [[ -z "$a" || -z "$b" ]]; then echo "FAIL[$tag]: missing output"; fails=$((fails+1)); return; fi
  if cmp -s "$a" "$b"; then
    echo "PASS[$tag] ($(stat -c%s "$a") bytes)"; passes=$((passes+1))
  else
    echo "FAIL[$tag]: outputs differ: $(cmp "$a" "$b" 2>&1 | head -1)"
    echo "    sizes: cpp=$(stat -c%s "$a") rs=$(stat -c%s "$b")"
    fails=$((fails+1))
  fi
}

run_case sample_default ""     "$WORK/sample.jpg"   "$TEXT_SINE"
run_case sample_alt     "-alt" "$WORK/sample.jpg"   "$TEXT_SINE"
run_case sample_gol     ""     "$WORK/sample.jpg"   "$SCRIPTS/game_of_life.ps1"
run_case noise_default  ""     "$WORK/noise.jpg"    "$SCRIPTS/matrix_rain1.ps1"
run_case noise_alt      "-alt" "$WORK/noise.jpg"    "$SCRIPTS/game_of_life.ps1"
run_case exif_oriented  ""     "$WORK/oriented.jpg" "$TEXT_SINE"

run_error_case(){ # tag option cover script  -> compare stderr (normalize prog name) + exit code
  local tag="$1" option="$2" cover="$3" script="$4"
  local d="$WORK/err_$tag"; mkdir -p "$d"
  local ce re; ce="$d/cpp.err"; re="$d/rs.err"
  ( cd "$d" && "$CPP" $option "$cover" "$script" >/dev/null 2>"$ce" ); local cpp_rc=$?
  ( cd "$d" && "$RS"  $option "$cover" "$script" >/dev/null 2>"$re" ); local rs_rc=$?
  sed -i "s/jpws-rs/jpws/g" "$re"
  if [[ $cpp_rc -eq $rs_rc ]] && diff -q "$ce" "$re" >/dev/null; then
    echo "PASS[err:$tag]"; passes=$((passes+1))
  else
    echo "FAIL[err:$tag]: rc cpp=$cpp_rc rs=$rs_rc"; diff "$ce" "$re" | head -5; fails=$((fails+1))
  fi
}

printf 'x%.0s' {1..20}  > "$WORK/bad.txt"
printf 'x%.0s' {1..20}  > "$WORK/tiny.jpg"
python3 -c "open('$WORK/big.ps1','wb').write(b'#'*10241)"
printf '\xff\xfeh\x00i\x00 there padding' > "$WORK/utf16.ps1"
run_error_case bad_image_ext  "" "$WORK/bad.txt"    "$TEXT_SINE"
run_error_case tiny_image     "" "$WORK/tiny.jpg"   "$TEXT_SINE"
run_error_case bad_script_ext "" "$WORK/sample.jpg" "$WORK/bad.txt"
run_error_case big_script     "" "$WORK/sample.jpg" "$WORK/big.ps1"
run_error_case utf16_script   "" "$WORK/sample.jpg" "$WORK/utf16.ps1"
run_error_case usage_err      "-x" "$WORK/sample.jpg" "$TEXT_SINE"

echo "----"; echo "passed=$passes failed=$fails"
[[ "$fails" -eq 0 ]] && echo "ALL GOLDEN PARITY CASES PASSED" || { echo "$fails FAILED"; exit 1; }
