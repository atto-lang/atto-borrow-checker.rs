#!/usr/bin/env bash
# Build one compiler's borrow-report tool, run it on the shared ownership
# programs, and compare its verdicts with the expected ones.
#
#   run.sh <rs|llvm|java> <compiler checkout> <new output dir> [--require-graphs]
#
# TOOL=<path> uses a report tool that is already built from that checkout:
# attoc, atto-llvm-borrow-report, or the Java classes directory.
# Exit status: 0 as expected, 1 a compiler disagrees, 2 the run did not happen.
set -euo pipefail
stop() { echo "run.sh: $*" >&2; exit 2; }
trap 'stop "line $LINENO failed"' ERR

[ $# -ge 3 ] || stop "usage: run.sh <rs|llvm|java> <compiler checkout> <new output dir> [--require-graphs]"
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dialect=$1
compiler=$(cd "$2" && pwd)
mkdir "$3"
out=$(cd "$3" && pwd)
shift 3

# The report names a commit, so the checkout has to be that commit.
git -C "$compiler" diff --quiet HEAD || stop "$compiler has uncommitted changes"
sha=$(git -C "$compiler" rev-parse HEAD)

cargo build --quiet --locked --release --manifest-path "$root/Cargo.toml" --bin atto-borrow-conform
conform=${CARGO_TARGET_DIR:-$root/target}/release/atto-borrow-conform
programs=$here/programs.json
"$conform" render-programs "$programs" "$dialect" "$out/programs"

tool=${TOOL:-}
cd "$compiler"
case $dialect in
rs)
  if [ -z "$tool" ]; then
    cargo build --quiet --locked --release --bin attoc --target-dir "$out/build"
    tool=$out/build/release/attoc
  fi
  mkdir "$out/reports"
  for program in "$out"/programs/*.atto; do
    # attoc exits 1 for a rejected program. The report carries the verdict,
    # and a missing report fails the comparison.
    "$tool" --check "$program" --compiler-git-sha "$sha" \
      --borrow-report "$out/reports/$(basename "$program").jsonl" >/dev/null 2>&1 || true
  done
  cat "$out"/reports/*.jsonl > "$out/report.jsonl"
  ;;
llvm)
  if [ -z "$tool" ]; then
    cmake -S . -B "$out/build" -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF \
      -DLLVM_DIR="$("${LLVM_CONFIG:-llvm-config}" --cmakedir)" >/dev/null
    cmake --build "$out/build" --target atto-llvm-borrow-report --parallel >/dev/null
    tool=$out/build/atto-llvm-borrow-report
  fi
  "$tool" --emit-borrow-report "$out"/programs/*.atto --out "$out/report.jsonl" --compiler-git-sha "$sha"
  ;;
java)
  if [ -z "$tool" ]; then
    mvn -q -DskipTests compile
    tool=$compiler/target/classes
  fi
  java -cp "$tool" dev.oreslang.types.BorrowReportCli \
    --emit-borrow-report "$out"/programs/*.atto --out "$out/report.jsonl" --compiler-git-sha "$sha"
  ;;
*) stop "no borrow report tool for $dialect" ;;
esac

status=0
"$conform" check-programs "$programs" "$dialect" "$out/report.jsonl" "$@" > "$out/result.jsonl" || status=$?
grep -v '"outcome":"PASS"' "$out/result.jsonl" || true
exit "$status"
