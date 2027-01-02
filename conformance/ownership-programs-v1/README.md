# Shared ownership programs

90 small programs that ask every Atto compiler the same ownership questions:
44 valid ones and 46 that must be rejected. Each case has one expected verdict.
The body of `main`, or of an actor's `receive`, is written once, with placeholders for the operations that
compilers still spell differently:

| Placeholder | Meaning | llvm | rs | java | cranelift |
| --- | --- | --- | --- | --- | --- |
| `<<lend c>>` | Lend for reading during a call | `rt borrow c` | `c` | `borrow! c` | `c` |
| `<<lend_mut c>>` | Lend for writing during a call | `rt mut borrow c` | `borrow! c` | `borrow! mut c` | `borrow! mut c` |
| `<<take c>>` | Move | `rt take c` | `take! c` | `take! c` | `take! c` |
| `<<loan v c>>` | Named read loan | `val v = borrow! c;` | `val v = borrow! c;` | `val v = borrow! c;` | `val v = borrow! c;` |
| `<<loan_mut w c>>` | Named write loan | `val w = borrow! mut c;` | `val w = borrow! mut c;` | `val w = borrow! mut c;` | `val w = borrow! mut c;` |
| `<<bind a c>>` | Variable that borrows | none | `let mut C a <- c;` | `let mut C a <- c;` | `let mut C a <- c;` |
| `<<mail>>` | The object that an actor was sent | none | none | none | `mail.value` |
| `<<send c>>` | Send to an actor, which then owns it | none | none | none | `sink.send(take! c);` |

`mail` can also be the operand of another operation, as in `<<take mail>>`. A case that
uses it is the body of a `receive`, and `main` is empty.

`programs.json` holds the cases and the spellings. The `spec` dialect is the
call syntax of atto-spec. It checks this repository's source rules. The `cranelift`
dialect is for the frontend that compiles general actors. atto-source.llvm has a
copy of it next to its C++ one, so two compilers run there: `llvm` is the C++ one,
and `llvm-actors` is the copy, which gets the `cranelift` programs. atto-source.rs also
has a copy, in `nominal/`, and `rs-nominal` runs the programs on it. That copy comes from
atto-source.llvm, so it is the last of the three to get a change. `net` has the same
spelling as `cranelift`, and its own checker.

## Run it

```sh
conformance/ownership-programs-v1/run.sh llvm ../atto-source.llvm out-llvm --require-graphs
```

The script builds the compiler's report tool (or uses `TOOL=<path>`), writes the
programs, and compares the verdicts. It takes `rs`, `rs-nominal`, `llvm`,
`llvm-actors`, `java`, `graal`, `cranelift` or `net`. Status 0 means
as expected, 1 means a compiler disagrees, and 2 means the run did not happen.
The workflow `shared-ownership-programs.yml` runs it for all eight, and a compiler
repository can call that workflow for its own commits.

To run the steps by hand, use `atto-borrow-conform render-programs` and
`check-programs`.

## Random programs

```sh
conformance/ownership-programs-v1/run.sh rs ../atto-source.rs out-rs --random 1 1000
```

This also runs 1,000 random programs. The same seed gives the same programs on
every machine, and the workflow uses seed 1. The results are in `out-rs/random`.

The programs mix moves, loans, function and method calls, sends to an actor, branches, `match`, loops,
`break`, `continue`, early returns and new values for old variables. They also use
`let a <- b` and `set a <- b`, which borrow, `set a <- take! b`, and `try` with
`catch`, `finally` and `throw`, and `if` and `match` that give a number or an object. A third of them are the `receive` of an actor, and their first
object is the one that it was sent. About half of them must be rejected.
The expected verdict comes from a small flow analysis in
`src/random_ownership_v1.rs`. It shares no code with the checker or a compiler.
Programs without one clear verdict are thrown away: those that deserve both a
move error and a borrow error, and those that raise the open question below. An arrow loan ends when
its variable is set again or goes out of scope, and a compiler may end it at the last
use; a program is kept only if both readings give the same verdict. Programs that
write, move or lend a variable that may be borrowing are thrown away too. In the same
way, a compiler may assume that any statement in a `try` can throw, and that an error
can pass a `catch`.

A dialect lists parts that its compiler does not support yet under
`random_skip`, each with a reason: `array` (arrays of objects and loops over them), `arrow`, `beside` (a call that lends an object and whose next
argument is an `if` or `match` that may use the same object), `for` (loops with a step that reads
an object), `loan`, `jump` (`break` and `continue`), `leave` (a
loop that always ends with `break` in its first run, or that moves an outer object and then
leaves; a compiler that assumes every loop can repeat rejects safe ones), `mail` (received objects),
`match`, `replace` (a new value for a variable), `send`, `try` or `value` (`if` and `match` that give a value).

To look at a failing program, open `out-rs/random/programs/<case>.atto`. If the
compiler is wrong, add a short version of it to `programs.json`.

## Outcomes

| Outcome | Fails | Meaning |
| --- | --- | --- |
| `PASS` | no | Right verdict and code, and the exported graph gives the same answer |
| `PASS_WITHOUT_GRAPH` | with `--require-graphs` | Right verdict and code, with no graph to confirm it |
| `GAP` | no | The compiler has no spelling for an operation in this case |
| `KNOWN_FAILURE` | no | Listed under `known` with a reason, and still wrong, or refused with a diagnostic listed under `known_codes` |
| `KNOWN_FAILURE_FIXED` | yes | Listed under `known` but right now, so remove the entry |
| `WRONG_VERDICT`, `WRONG_CODE` | yes | The compiler gives another answer |
| `GRAPH_DISAGREES` | yes | The compiler is right, but its exported graph says otherwise |
| `NOT_ANALYSED` | yes | A syntax or type error, or a helper was rejected, before the question was asked |
| `MISSING` | yes | No record for this case |

A graph counts only if its source hash matches the program that this command
renders. A report from another compiler, or one that mixes compiler commits, is refused.

## Results on 1 January 2027

| Compiler | Pass | Pass without graph | Gap | Known failure |
| --- | --- | --- | --- | --- |
| java | 37 | 48 | 0 | 5 |
| llvm | 62 | 0 | 28 | 0 |
| rs | 55 | 16 | 19 | 0 |
| cranelift | 90 | 0 | 0 | 0 |
| llvm-actors | 90 | 0 | 0 | 0 |
| rs-nominal | 76 | 14 | 0 | 0 |
| net | 15 | 70 | 0 | 5 |

19 gaps are the cases in which an actor is sent an object. The C++ compiler has no general
actors, and these programs are not written for `rs` yet. java rejects 5 valid cases, listed under
`known`; no compiler accepts a program that must be rejected. 8 of the rs cases
without a graph are rejected inside a loop body: the export stops at the error,
and a graph that stops there cannot say whether the loop repeats.

The 8 cases named `*-suspend-*` wait with `await` while a value is owned or lent. rs
and java export no graph for a function that waits. The C++ compiler refuses every
`susp` declaration, so these are gaps, and so is `ok-arrow-in-loop`, because it has no `<-`.

Random programs, seed 1, 1,000 each:

| Compiler | Right | Of those, confirmed by a graph | Left out |
| --- | --- | --- | --- |
| java | 997, and 3 known refusals | 9 | named loans |
| llvm | 1,000 | 1,000 | arrows, `match`, `try`, new values for variables, sends, mail |
| rs | 1,000 | 275 | sends, mail |
| cranelift | 1,000 | 959 | nothing |
| llvm-actors | 1,000 | 625 | nothing |
| rs-nominal | 1,000 | 380 | nothing |
| net | 1,000 | 2 | named loans |

The rows need atto-source.llvm daa364c893, atto-source.java d5f9fa9f,
atto-source.rs with [#2584](https://github.com/atto-lang/atto-source.rs/pull/2584)
(`rs-nominal`: [#2596](https://github.com/atto-lang/atto-source.rs/pull/2596)) and
atto-source.cranelift with
[#1365](https://github.com/atto-lang/atto-source.cranelift/pull/1365), or newer. Older versions reject some valid programs. `llvm-actors` and
`rs-nominal` have fewer graphs until the next copy of the cranelift frontend.

`net` exports a graph only for a few functions, so most of its rows have none. Its 5
known failures are valid programs that it refuses, because a named loan
(`val v = borrow! c;`) lasts until the end of its scope instead of its last use. The
random programs for `net` leave named loans out. Its row needs
[atto-source.net#1532](https://github.com/atto-lang/atto-source.net/pull/1532), and the
`llvm` row needs [atto-source.llvm#2993](https://github.com/atto-lang/atto-source.llvm/pull/2993).

`graal` is atto-source.graal, which has its own copy of the Java checker. It takes the
`java` programs and gives the same numbers as `java`.

These numbers cover these programs only and are not proof of a complete checker.

## Moving an object out of a loop

A loop may move an object from outside if it cannot start again after the move:
`break`, `return` or an error that leaves the loop follows. This is the owner's
ruling of 1 January 2027, written down in
[atto-spec#1367](https://github.com/atto-lang/atto-spec/pull/1367). `continue` does not
count, and `break` ends only its own loop. After the loop the object counts as moved
if any way out moved it. The cases are `ok-move-then-*`, `reject-move-then-*` and
`reject-use-after-move-then-break`.

The random programs have such loops too. The step of a `for` whose body always leaves
the loop never runs. No rule says whether a compiler may still check it, so no random
program has one. Nor does one move an outside object and give the variable a new value
in the same loop.

## Programs in two files

On java and graal an actor may not use a class of its own file. If a dialect has a
`library`, each program with an actor gets its class and helpers in
`library/<case>.atto` and imports them. The report tool then needs `--link-imports`
([atto-source.java#4462](https://github.com/atto-lang/atto-source.java/pull/4462),
[atto-source.graal#166](https://github.com/atto-lang/atto-source.graal/pull/166)), and it
has no graph for such a program. The program calls the helpers by their plain name, which
needs [atto-source.java#4450](https://github.com/atto-lang/atto-source.java/pull/4450) and
[atto-source.graal#160](https://github.com/atto-lang/atto-source.graal/pull/160).

`known_codes` lists diagnostics of rules that only one compiler has. Refusing a program
with one of them is a known failure. Accepting a program that must be rejected never is.
java has one: in a function that may wait, no named loan may be live at the end of a
loop round (`E_LOAN_SUSPEND`).

## Arrays of objects

A random program may add objects to an array, replace, read and name its elements, move
the array, and loop over it. The array is lent until the loop ends, because its elements
are borrowed (atto-spec, chapter 27, loops). Changing or replacing it in the body is
therefore a borrow error. Moving the array and leaving its own loop at once can be read
in two ways, so no random program does it.

An array of numbers or strings is not covered. Its elements are copied, and the spec does
not say whether the body may change such an array.

These programs need [atto-source.java#4430](https://github.com/atto-lang/atto-source.java/pull/4430)
and [atto-source.graal#154](https://github.com/atto-lang/atto-source.graal/pull/154), or newer.
Before those, both accepted 5 of 1,000 programs that changed an array during its loop.
`llvm` and `rs` leave arrays out.

## Change it

Add a case with an id that starts with `ok-` or `reject-`; a rejection names the
canonical code (`atto-borrow-conform registry`). Every dialect must list every
operation and every helper, using `null` where it has no spelling, so that a gap
is always visible. Methods of the class go under `methods`, once for all dialects; a
program contains only the ones it calls. `tests/ownership_programs_v1.rs` pins the number of gaps.
