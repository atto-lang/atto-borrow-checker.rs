#!/usr/bin/env bash
# Build one compiler's borrow-report tool, run it on the shared ownership
# programs, and compare its verdicts with the expected ones.
#
#   run.sh <rs|rs-nominal|llvm|llvm-actors|java|graal|cranelift|net> <compiler checkout> <new output dir> [--require-graphs]
#          [--random <seed> <count>]
#
# --random also runs that many random programs. The same seed gives the same ones.
#
# TOOL=<path> uses a report tool that is already built from that checkout:
# attoc, atto-nominal-wasm, atto-llvm-borrow-report, atto-llvm, the Java class path (classes and libraries), or
# attoc-cranelift, oresnet.dll.
# Exit status: 0 as expected, 1 a compiler disagrees, 2 the run did not happen.
set -euo pipefail
stop() { echo "run.sh: $*" >&2; exit 2; }
trap 'stop "line $LINENO failed"' ERR

usage="usage: run.sh <rs|rs-nominal|llvm|llvm-actors|java|graal|cranelift|net> <compiler checkout> <new output dir> [--require-graphs] [--random <seed> <count>]"
[ $# -ge 3 ] || stop "$usage"
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
name=$1 dialect=$1 backend=$1
case $name in
# atto-source.llvm and atto-source.rs have two compilers each. One of them uses a
# copy of the cranelift frontend, so it takes the same programs.
llvm-actors) dialect=cranelift backend=llvm ;;
rs-nominal) dialect=cranelift backend=rs ;;
# atto-source.graal has its own copy of the Java checker, and its reports say java too.
graal) dialect=java backend=java ;;
esac
compiler=$(cd "$2" && pwd)
mkdir "$3"
out=$(cd "$3" && pwd)
shift 3
graphs=()
seed= count=
while [ $# -gt 0 ]; do
  case $1 in
  --require-graphs) graphs=(--require-graphs); shift ;;
  --random) [ $# -ge 3 ] || stop "$usage"; seed=$2 count=$3; shift 3 ;;
  *) stop "$usage" ;;
  esac
done

# The report names a commit, so the checkout has to be that commit.
git -C "$compiler" diff --quiet HEAD || stop "$compiler has uncommitted changes"
sha=$(git -C "$compiler" rev-parse HEAD)

cargo build --quiet --locked --release --manifest-path "$root/Cargo.toml" --bin atto-borrow-conform
conform=${CARGO_TARGET_DIR:-$root/target}/release/atto-borrow-conform
tool=${TOOL:-}
cd "$compiler"

# Build the report tool once.
case $name in
rs)
  if [ -z "$tool" ]; then
    cargo build --quiet --locked --release --bin attoc --target-dir "$out/build"
    tool=$out/build/release/attoc
  fi
  ;;
rs-nominal)
  if [ -z "$tool" ]; then
    cargo build --quiet --locked --manifest-path nominal/wasm/Cargo.toml --bin atto-nominal-wasm --target-dir "$out/build"
    tool=$out/build/debug/atto-nominal-wasm
  fi
  ;;
llvm)
  if [ -z "$tool" ]; then
    cmake -S . -B "$out/build" -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF \
      -DLLVM_DIR="$("${LLVM_CONFIG:-llvm-config}" --cmakedir)" >/dev/null
    cmake --build "$out/build" --target atto-llvm-borrow-report --parallel >/dev/null
    tool=$out/build/atto-llvm-borrow-report
  fi
  ;;
llvm-actors)
  if [ -z "$tool" ]; then
    cargo build --quiet --locked --manifest-path nominal-compiler/Cargo.toml --bin atto-llvm --target-dir "$out/build"
    tool=$out/build/debug/atto-llvm
  fi
  ;;
java | graal)
  if [ -z "$tool" ]; then
    # Linking a program with imports needs the compiler's libraries too.
    mvn -q -DskipTests compile dependency:build-classpath -DincludeScope=runtime -Dmdep.outputFile="$out/classpath"
    tool=$compiler/target/classes:$(cat "$out/classpath")
  fi
  ;;
cranelift)
  if [ -z "$tool" ]; then
    cargo build --quiet --locked --release --bin attoc-cranelift --target-dir "$out/build"
    tool=$out/build/release/attoc-cranelift
  fi
  ;;
net)
  if [ -z "$tool" ]; then
    dotnet build compiler/Ores.Net.Compiler -c Release -o "$out/build" --nologo -v q >/dev/null
    tool=$out/build/oresnet.dll
  fi
  ;;
*) stop "no borrow report tool for $name" ;;
esac

# compare <programs.json> <dir>: write the programs, export a report, judge it.
compare() {
  local programs=$1 dir=$2 program verdict=0
  "$conform" render-programs "$programs" "$dialect" "$dir/programs"
  case $name in
  rs)
    mkdir "$dir/reports"
    for program in "$dir"/programs/*.atto; do
      # attoc exits 1 for a rejected program. The report carries the verdict,
      # and a missing report fails the comparison.
      "$tool" --check "$program" --compiler-git-sha "$sha" \
        --borrow-report "$dir/reports/$(basename "$program").jsonl" >/dev/null 2>&1 || true
    done
    cat "$dir"/reports/*.jsonl > "$dir/report.jsonl"
    ;;
  llvm-actors | rs-nominal)
    # They report on one program at a time.
    mkdir "$dir/reports"
    for program in "$dir"/programs/*.atto; do
      "$tool" --emit-borrow-report "$program" --out "$dir/reports/$(basename "$program").jsonl" --compiler-git-sha "$sha"
    done
    cat "$dir"/reports/*.jsonl > "$dir/report.jsonl"
    ;;
  net)
    # One program at a time too, and each start of .NET takes a while, so four at once.
    mkdir "$dir/reports"
    (cd "$dir/programs" && printf '%s\n' *.atto) | xargs -P 4 -I{} \
      dotnet "$tool" --emit-borrow-report "$dir/programs/{}" --out "$dir/reports/{}.jsonl" --compiler-git-sha "$sha"
    cat "$dir"/reports/*.jsonl > "$dir/report.jsonl"
    ;;
  llvm | cranelift)
    "$tool" --emit-borrow-report "$dir"/programs/*.atto --out "$dir/report.jsonl" --compiler-git-sha "$sha"
    ;;
  java | graal)
    java -cp "$tool" dev.oreslang.types.BorrowReportCli \
      --emit-borrow-report "$dir"/programs/*.atto --out "$dir/report.jsonl" --compiler-git-sha "$sha" --link-imports
    ;;
  esac
  "$conform" check-programs "$programs" "$dialect" "$dir/report.jsonl" --backend "$backend" ${graphs[@]+"${graphs[@]}"} \
    > "$dir/result.jsonl" || verdict=$?
  grep -v '"outcome":"PASS"' "$dir/result.jsonl" || true
  [ "$verdict" -le "$status" ] || status=$verdict
}

status=0
compare "$here/programs.json" "$out"
if [ -n "$seed" ]; then
  mkdir "$out/random"
  "$conform" random-programs "$here/programs.json" "$dialect" "$seed" "$count" > "$out/random/programs.json"
  compare "$out/random/programs.json" "$out/random"
fi
exit "$status"
