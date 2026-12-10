import test from 'node:test';
import assert from 'node:assert/strict';
import {verifyClosedLoanPaths} from './closed-loan-path-oracle.mjs';
const result=verifyClosedLoanPaths();
const expected={
  "graphs": 122,
  "programs": 263520,
  "accepted": 10399,
  "rejected": 253121,
  "pathsRepresented": 1060560,
  "witnesses": {
    "skip_end_guard": {
      "edges": [
        [
          1
        ],
        [
          2
        ],
        [
          3
        ],
        [
          4
        ],
        []
      ],
      "ops": [
        "end",
        "noop",
        "noop",
        "noop",
        "return"
      ],
      "expected": false,
      "changed": true
    },
    "ignore_conflict": {
      "edges": [
        [
          1
        ],
        [
          2
        ],
        [
          3
        ],
        [
          4
        ],
        []
      ],
      "ops": [
        "issue",
        "conflict",
        "end",
        "noop",
        "return"
      ],
      "expected": false,
      "changed": true
    },
    "ignore_trap": {
      "edges": [
        [
          1
        ],
        [
          2
        ],
        [
          3
        ],
        [
          4
        ],
        []
      ],
      "ops": [
        "issue",
        "trap",
        "end",
        "noop",
        "return"
      ],
      "expected": false,
      "changed": true
    },
    "intersection_may": {
      "edges": [
        [
          1,
          2
        ],
        [
          2
        ],
        [
          3
        ],
        [
          4
        ],
        []
      ],
      "ops": [
        "noop",
        "issue",
        "noop",
        "noop",
        "return"
      ],
      "expected": false,
      "changed": true
    },
    "must_return": {
      "edges": [
        [
          1,
          2
        ],
        [
          2
        ],
        [
          3
        ],
        [
          4
        ],
        []
      ],
      "ops": [
        "noop",
        "issue",
        "noop",
        "noop",
        "return"
      ],
      "expected": false,
      "changed": true
    },
    "union_must": {
      "edges": [
        [
          1,
          2
        ],
        [
          2
        ],
        [
          3
        ],
        [
          4
        ],
        []
      ],
      "ops": [
        "noop",
        "issue",
        "end",
        "noop",
        "return"
      ],
      "expected": false,
      "changed": true
    }
  },
  "scope": "all ordered five-node reachable DAGs with a single return sink, one arbitrary loan, at most one issue, abstract conflict and trap operations; no Rust implementation, SSA or compiler refinement"
};
test('exhaustive path and abstract dataflow agreement',()=>{
 const {witnesses,...summary}=result;
 const {witnesses:_,...expectedSummary}=expected;
 assert.deepEqual(summary,expectedSummary);
 assert.equal(result.programs,result.accepted+result.rejected);
});
for(const [name,witness] of Object.entries(expected.witnesses))test('detects '+name,()=>assert.deepEqual(result.witnesses[name],witness));
test('mutation inventory',()=>assert.deepEqual(Object.keys(result.witnesses),Object.keys(expected.witnesses)));
