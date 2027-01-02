# Suspension and re-entrancy: what is proved

`cargo test --lib soundness` proves, for the checker code itself and not for a
copy of it, that a program accepted by the V0 engine cannot race, use a
stale reference, block itself on a state guard, or lose or double-free an owner
when it suspends, moves to another thread, is cancelled, or is re-entered. The
loop engine has no threads, guards or sends. For it, the same command proves that
no accepted loop uses a moved value, breaks a loan, or suspends while one may live.

## The method

Both proofs compare the real `apply` function with a small independent machine
that runs the operations and fails when one does harm.

| Engine | Proof | Shows |
| --- | --- | --- |
| V0 (`src/lib.rs`) | `src/suspension_soundness_v1.rs` | Every accepted operation is safe from every state that satisfies the invariant, and keeps the invariant, whatever other tasks do in between |
| Cyclic (`src/cyclic_v1.rs`) | `src/cyclic_v1/soundness.rs` | Every accepted operation is safe in every execution that a state stands for, and joining two paths loses no possible execution |

Each proof covers every state over a small set of owners, loans and fields, not
only the states that test programs reach. By induction this covers programs of
any length and, with the join, loops of any number of rounds. For V0 a separate
test checks that entries which an operation does not name never change its
verdict, so that a few owners stand for any number. For the cyclic engine, the
step from one root and two loans to any number is an argument and not a test:
the engine compares places only by overlap, and the model has every kind.

More tests run whole programs with branches and loops, and every interleaving of
two accepted receives of one re-entrant actor.

## What it assumes

- The operation list is complete. Every place where the program may wait is a
  `Suspend`, also inside a function that it calls. The front end must ensure this.
- The facts about types (`Copy`, `Send`, `Sync`) are true.
- The runtime's state guard gives readers and writers correct access. A
  re-entrant actor needs one guard holder per receive, not per actor.
- At a suspension the frame may move, and then references to it are stale.

## What it does not show

- **Atomicity.** A receive that reads the state in one scope, suspends, and writes
  in another can overwrite a newer value. There is no race, and the checker
  accepts it. `a_stale_read_is_race_free_but_not_atomic` shows such a program.
  Use one scope, read again after the wait, or declare a `serial` actor.
- **Progress.** Nothing here says that a waiting task is ever woken.
- **Compilers.** That a compiler emits the right operations, or keeps the
  ownership order in machine code, is tested with the shared ownership programs
  and not proved.
- **Cancellation by a back end.** When a task is cancelled at a suspension, it has
  to release what it owns minus what a pending send holds. The proof shows that
  this is exact, but `Proof` lists cleanup at returns only, so a back end cannot
  ask for it yet.
