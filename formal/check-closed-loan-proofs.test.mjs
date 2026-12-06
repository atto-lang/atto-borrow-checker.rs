import test from 'node:test';
import assert from 'node:assert/strict';
import { verifySolverResult } from './check-closed-loan-proofs.mjs';

const expected = [['safety', 'unsat'], ['witness', 'sat']];
const good = { status: 0, signal: null, stderr: '', stdout: 'safety\nunsat\nwitness\nsat\n' };
test('exact transcript', () => verifySolverResult(good, expected));
for (const [name, patch] of [
  ['missing solver', { error: new Error('ENOENT') }],
  ['timeout', { error: new Error('ETIMEDOUT') }],
  ['signal', { signal: 'SIGKILL', status: null }],
  ['nonzero status', { status: 1 }],
  ['stderr', { stderr: 'warning' }],
  ['unknown', { stdout: good.stdout.replace('unsat', 'unknown') }],
  ['wrong verdict', { stdout: good.stdout.replace('unsat', 'sat') }],
  ['missing witness', { stdout: 'safety\nunsat\n' }],
  ['extra result', { stdout: good.stdout + 'sat\n' }],
  ['wrong label', { stdout: good.stdout.replace('safety', 'other') }],
  ['reordered pairs', { stdout: 'witness\nsat\nsafety\nunsat\n' }],
]) test('rejects ' + name, () => assert.throws(() => verifySolverResult({ ...good, ...patch }, expected)));
