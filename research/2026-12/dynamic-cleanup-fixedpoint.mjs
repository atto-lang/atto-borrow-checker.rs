import assert from 'node:assert/strict';

// Independent finite transition model, not execution of the Rust ledger.
// Three owner slots and at most four successful acquisitions; fixed-point closure.
const slots = [1, 2, 3];
const commands = [
  ...slots.map(o => ['acquire', o]),
  ...slots.flatMap(a => slots.map(b => ['move', a, b])),
  ...slots.map(o => ['transfer', o]),
  ...slots.map(o => ['drop', o]),
  ['unwind'], ['next'], ['finish'],
  ...[0, 1, 2, 3, 4, 5].map(g => ['ack', g]),
];
const initial = { phase: 'running', next: 1, live: [], pending: 0, done: [], sent: [] };
const key = s => JSON.stringify(s);
function step(s, [op, a, b]) {
  const n = structuredClone(s);
  const idx = n.live.findIndex(x => x[0] === a);
  const idle = !n.pending;
  const running = idle && n.phase === 'running';
  switch (op) {
    case 'acquire':
      if (!running || idx !== -1 || n.next > 4) return null;
      n.live.push([a, n.next++]); break;
    case 'move':
      if (!running || idx === -1 || n.live.some(x => x[0] === b)) return null;
      n.live[idx][0] = b; break;
    case 'transfer':
      if (!running || idx === -1) return null;
      n.sent.push(n.live.splice(idx, 1)[0][1]); break;
    case 'drop':
      if (!running || idx === -1) return null;
      n.pending = n.live.splice(idx, 1)[0][1]; break;
    case 'unwind':
      if (!running) return null;
      n.phase = 'unwinding'; break;
    case 'next':
      if (!idle || n.phase !== 'unwinding') return null;
      n.pending = n.live.pop()?.[1] ?? 0; break;
    case 'ack':
      if (!n.pending || n.pending !== a) return null;
      n.done.push(n.pending); n.pending = 0; break;
    case 'finish':
      if (!idle || n.phase !== 'unwinding' || n.live.length) return null;
      n.phase = 'retired'; break;
    default: throw new Error('unknown command');
  }
  return n;
}
function invariant(s) {
  const generations = s.live.map(x => x[1]);
  assert.equal(new Set(s.live.map(x => x[0])).size, s.live.length);
  assert.deepEqual(generations, [...generations].sort((a, b) => a - b));
  const all = [...generations, ...s.done, ...s.sent, ...(s.pending ? [s.pending] : [])];
  assert.deepEqual(all.sort((a, b) => a - b), Array.from({length: s.next - 1}, (_, i) => i + 1));
  if (s.phase === 'retired') assert.ok(!s.pending && !s.live.length);
}
const seen = new Set([key(initial)]);
let frontier = [initial], accepted = 0, rejected = 0, retired = 0;
let depth = 0, rankChecks = 0, progressStates = 0;
const rank = s => s.phase === 'retired' ? 0 : 2 * s.live.length + Number(Boolean(s.pending)) + 1;
while (frontier.length) {
  assert.ok(depth++ < 100, 'finite model failed to reach closure');
  const next = [];
  for (const s of frontier) {
    invariant(s);
    // Every unwinding state has an enabled progress operation, assuming
    // a pending physical destructor eventually acknowledges completion.
    if (s.phase === 'unwinding') {
      const progress = s.pending ? ['ack', s.pending] : s.live.length ? ['next'] : ['finish'];
      const successor = step(s, progress);
      assert.ok(successor);
      assert.equal(rank(successor), rank(s) - 1);
      progressStates++;
    }
    for (const command of commands) {
      const n = step(s, command);
      if (!n) { rejected++; continue; }
      accepted++;
      invariant(n);
      if (command[0] === 'next' && s.live.length) {
        assert.equal(n.pending, Math.max(...s.live.map(x => x[1])));
      }
      if (s.pending) assert.deepEqual(command, ['ack', s.pending]);
      if (s.phase === 'unwinding') {
        assert.ok(['next', 'ack', 'finish'].includes(command[0]));
        if (key(s) === key(n)) {
          assert.deepEqual(command, ['next']);
          assert.ok(!s.live.length && !s.pending);
        } else {
          assert.equal(rank(n), rank(s) - 1);
          rankChecks++;
        }
      }
      if (s.phase === 'retired') assert.fail('retired state admitted a transition');
      if (!seen.has(key(n))) {
        seen.add(key(n)); next.push(n);
        if (n.phase === 'retired') retired++;
      }
    }
  }
  frontier = next;
}
assert.ok(retired > 0 && accepted > 0 && rejected > 0);
assert.ok(rankChecks > 0 && progressStates > 0);
console.log(JSON.stringify({ states: seen.size, accepted, rejected, retired, depth, rankChecks, progressStates, scope: 'finite fixed-point model only' }));
