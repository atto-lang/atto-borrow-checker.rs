// Finite research oracle; no production admission or guest/runtime claim.
// Two feasible predecessors, one preexisting loan, one requested loan.
// Root equality models whole-owner aliasing only; projections and reborrows excluded.
function verifyJoin() {
  const roots = [0, 1, 2];
  const modes = ["shared", "exclusive"];
  const worlds = roots.flatMap(root => roots.flatMap(request =>
    modes.flatMap(mode => [false, true].map(live => ({root, request, mode, live})))));
  const conflicts = (oldMode, newMode) => oldMode === "exclusive" || newMode === "exclusive";
  const valid = (world, mode) => !world.live || world.root !== world.request || !conflicts(world.mode, mode);
  const assert = (value, message) => { if (!value) throw new Error(message); };
  let cases = 0, exactAccepted = 0, conservativeAccepted = 0, falseRejects = 0, mutantUnsafe = 0;
  for (const a of worlds) for (const b of worlds) for (const mode of modes) {
    const paths = [a, b];
    const exact = paths.every(w => valid(w, mode));
    // Drop path correlation, but preserve liveness and the root/mode pair.
    const live = paths.filter(w => w.live);
    const requests = new Set(paths.map(w => w.request));
    const conservative = live.every(w => !requests.has(w.root) || !conflicts(w.mode, mode));
    assert(!conservative || exact, "union checker admits an infeasible exclusive loan");
    if (exact) exactAccepted++;
    if (conservative) conservativeAccepted++;
    if (exact && !conservative) falseRejects++;
    if (valid(a, mode) && !exact) mutantUnsafe++;
    cases++;
  }
  // Cross-predecessor collisions must not be mistaken for an actual conflict.
  const x = {root:0,request:1,mode:"exclusive",live:true};
  const y = {root:1,request:0,mode:"exclusive",live:true};
  assert(valid(x,"exclusive") && valid(y,"exclusive"), "correlation witness");
  assert(!valid({root:0,request:0,mode:"shared",live:true},"exclusive"), "exclusive conflict");
  assert(valid({root:0,request:0,mode:"shared",live:true},"shared"), "shared compatibility");
  assert(cases === 2592 && falseRejects > 0 && mutantUnsafe > 0, "nonvacuity");
  return {cases, exactAccepted, conservativeAccepted, falseRejects, mutantUnsafe};
}
console.log(JSON.stringify(verifyJoin()));
