# Conformance corpus

- `graph-cases-v1.json`: the canonical L1 ownership-graph corpus (59 cases).
  Backends pin it by commit plus git blob SHA; they do not vendor copies.
- `graph-cases-hybrid-v1.json`: 18 branch and loop cases for the hybrid verdict
  (`"engine": "hybrid"`): graphs V0 rejects only at its join/cycle limits.
- `ownership-programs-v1/`: [57 programs with one expected verdict each](ownership-programs-v1/README.md), and random ones,
  spelled for each compiler.
- `examples/`: **synthetic** golden files that show the result and report
  formats. They are not results from any real backend.

See [the conformance plan](../docs/CONFORMANCE_PLAN.md) and
[the wire format](../docs/WIRE_FORMAT_V1.md).

```sh
cargo build --release --bin atto-borrow-conform
B=target/release/atto-borrow-conform
$B graph-cases   conformance/graph-cases-v1.json                    # canonical self-check
$B graph-results conformance/graph-cases-v1.json llvm-results.jsonl # L1, one backend
$B cross-check   java-report.jsonl                                  # L3
P=conformance/ownership-programs-v1/programs.json
$B render-programs $P llvm out/llvm                                 # shared ownership programs
$B check-programs  $P llvm llvm-report.jsonl                        # compare the verdicts
$B registry                                                         # code → class → families
```
