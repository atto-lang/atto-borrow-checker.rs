// Research oracle only. Finite origin unions and early-drop admission.
// Run: node formal/research-origin-union-drop-v1.mjs
// A world is a pair of concrete roots (one per live immutable loan).
// At a CFG join, the two worlds are possible alternatives. Abstract each
// loan by the union of its possible roots. No pointers, FFI, or runtime claims.
function check() {
  const roots = [0, 1, 2];
  const worlds = roots.flatMap(a => roots.map(b => [a, b]));
  const assert = (ok, message) => { if (!ok) throw new Error(message); };
  let cases = 0, permitted = 0, denied = 0, mutantFailures = 0;
  for (const left of worlds) for (const right of worlds) {
    for (let live = 0; live < 4; live++) {
      const unions = [new Set([left[0], right[0]]), new Set([left[1], right[1]])];
      for (const owner of roots) {
        const safe = [left, right].every(world =>
          world.every((root, loan) => !(live & (1 << loan)) || root !== owner));
        const admit = unions.every((origins, loan) =>
          !(live & (1 << loan)) || !origins.has(owner));
        assert(admit === safe, "origin union changed drop admission");
        // Negative control: retaining only the first predecessor at the join.
        const mutant = left.every((root, loan) =>
          !(live & (1 << loan)) || root !== owner);
        if (mutant && !safe) mutantFailures++;
        if (admit) permitted++; else denied++;
        cases++;
      }
    }
  }
  assert(cases === 972 && permitted > 0 && denied > 0 && mutantFailures > 0,
    "nonvacuity or enumeration regression");
  return {cases, permitted, denied, mutantFailures};
}
console.log(JSON.stringify(check()));
