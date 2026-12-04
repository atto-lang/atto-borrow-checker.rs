import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const inventory = [
  ['ClosedLoanJoin.smt2', [
    ['must_implies_every_path', 'unsat'],
    ['no_may_implies_no_path', 'unsat'],
    ['must_implies_may', 'unsat'],
    ['join_order_independent', 'unsat'],
    ['old_must_only_return_false_pass', 'sat'],
    ['valid_branch_local_closed', 'sat'],
  ]],
  ['ExplicitLoanConflict.smt2', [
    ['no_missed_conflict', 'unsat'],
    ['no_spurious_conflict', 'unsat'],
    ['predecessor_order', 'unsat'],
    ['closed_paths_admitted', 'unsat'],
    ['nonconflicting_operation_admitted', 'unsat'],
    ['must_only_misses_conflict', 'sat'],
    ['unused_explicit_loan_conflict', 'sat'],
  ]],
];

export function verifySolverResult(result, expected) {
  if (result.error) throw result.error;
  assert.equal(result.signal, null, 'solver terminated by signal');
  assert.equal(result.status, 0, 'solver exited unsuccessfully');
  assert.equal(result.stderr, '', 'unexpected solver stderr');
  assert.equal(result.stdout, expected.flat().join('\n') + '\n', 'unexpected solver transcript');
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  let total = 0;
  for (const [name, expected] of inventory) {
    const proof = fileURLToPath(new URL(name, import.meta.url));
    const result = spawnSync('z3', ['-smt2', proof], {
      encoding: 'utf8', timeout: 30000, killSignal: 'SIGKILL', maxBuffer: 65536,
    });
    verifySolverResult(result, expected);
    total += expected.length;
    console.log(`${name}: ${expected.length} expected outcomes verified`);
  }
  assert.equal(total, 13);
  console.log('ABSTRACT_CLOSED_LOAN_SOLVER_OUTCOMES=13');
}
