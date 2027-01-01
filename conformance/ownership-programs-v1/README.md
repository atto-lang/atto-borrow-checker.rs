# Shared ownership programs

41 small programs that ask every Atto compiler the same ownership questions:
20 valid ones and 21 that must be rejected. Each case has one expected verdict.
The body of `main` is written once, with placeholders for the operations that
compilers still spell differently:

| Placeholder | Meaning | llvm | rs | java |
| --- | --- | --- | --- | --- |
| `<<lend c>>` | Lend for reading during a call | `rt borrow c` | `c` | `borrow! c` |
| `<<lend_mut c>>` | Lend for writing during a call | `rt mut borrow c` | `borrow! c` | `borrow! mut c` |
| `<<take c>>` | Move | `rt take c` | `take! c` | `take! c` |
| `<<loan v c>>` | Named read loan | no spelling yet | `val v = borrow! c;` | `val v = borrow! c;` |
| `<<loan_mut w c>>` | Named write loan | no spelling yet | `val w = borrow! mut c;` | `val w = borrow! mut c;` |

`programs.json` holds the cases and the spellings. The `spec` dialect is the
call syntax of atto-spec. It checks this repository's source rules.

## Run it

```sh
conformance/ownership-programs-v1/run.sh llvm ../atto-source.llvm out-llvm --require-graphs
```

The script builds the compiler's report tool (or uses `TOOL=<path>`), writes the
programs, and compares the verdicts. It takes `rs`, `llvm` or `java`. Status 0 means
as expected, 1 means a compiler disagrees, and 2 means the run did not happen.
The workflow `shared-ownership-programs.yml` runs it for all three, and a compiler
repository can call that workflow for its own commits.

To run the steps by hand, use `atto-borrow-conform render-programs` and
`check-programs`.

## Outcomes

| Outcome | Fails | Meaning |
| --- | --- | --- |
| `PASS` | no | Right verdict and code, and the exported graph gives the same answer |
| `PASS_WITHOUT_GRAPH` | with `--require-graphs` | Right verdict and code, with no graph to confirm it |
| `GAP` | no | The compiler has no spelling for an operation in this case |
| `KNOWN_FAILURE` | no | Listed under `known` with a reason, and still wrong |
| `KNOWN_FAILURE_FIXED` | yes | Listed under `known` but right now, so remove the entry |
| `WRONG_VERDICT`, `WRONG_CODE` | yes | The compiler gives another answer |
| `GRAPH_DISAGREES` | yes | The compiler is right, but its exported graph says otherwise |
| `NOT_ANALYSED` | yes | A syntax or type error, or a helper was rejected, before the question was asked |
| `MISSING` | yes | No record for this case |

A graph counts only if its source hash matches the program that this command
renders. A report from another compiler, or one that mixes compiler commits, is refused.

## Results on 31 December 2026

| Compiler | Pass | Pass without graph | Gap | Known failure |
| --- | --- | --- | --- | --- |
| java | 26 | 15 | 0 | 0 |
| llvm | 29 | 0 | 12 | 0 |
| rs | 38 | 3 | 0 | 0 |

No compiler gave a wrong verdict on a case it can compile. The llvm row needs
atto-source.llvm#2724, which lets class owners live inside branches and loops.
The rs row needs atto-source.rs#2485 and atto-source.rs#2489. Its 3 cases without a graph are rejected
inside a loop body: the export stops at the error, and a graph that stops there
cannot say whether the loop repeats.
These numbers cover these programs only and are not proof of a complete checker.

## Left out on purpose

Moving an outer owner and then leaving the loop with `break` is not a case.
The graph of such a program is safe, and the reference engine accepts it.
`language/ownership-lifetimes-v1.json` in atto-spec says that "repeated positions
cannot move outer owner", and rs and java reject it. Add the case when atto-spec
settles whether the exit makes a difference.

## Change it

Add a case with an id that starts with `ok-` or `reject-`; a rejection names the
canonical code (`atto-borrow-conform registry`). Every dialect must list every
operation and every helper, using `null` where it has no spelling, so that a gap
is always visible. `tests/ownership_programs_v1.rs` pins the number of gaps.
