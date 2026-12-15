# Restricted typed MIR wait census v1 (candidate)

Complements atto-spec#758 and atto-static-analysis.rs#12. No new language syntax.
Use the existing canonical paired-send ownership verifier, with a separate
independent compiler census of every modeled instruction's potential wait
effect. Bind the row to producer, function, block, ordinal, instruction ID,
source node. Missing/extra/duplicate/mismatched/unknown rows fail closed.
A possibly waiting operation must be represented by an explicit suspension
event; a combined effect must be split by a trusted lowering pass without
changing ownership or execution order. A bounded wait is still a potential
wait. No pinned-loan relaxation, arbitrary FFI or new runtime authority.

The resolver must independently compare typed source and lowered effects,
including implicit destructors, callbacks, eager future registration and
transitive waits. The test resolver is synthetic, not a compiler attestation.
No caller is entitled to trust an allow-all resolver. A no-wait row is not
a proof of termination or absence of circular wait. A wait event may be a
possible suspension even if the runtime completes it immediately.

Only the existing acyclic MIR ownership subset is accepted; all base errors
and paired-send settlement rules are retained. Actual call/resource identities,
AND/OR wait dependency graphs, actor receive admission, scheduler fairness,
physical retirement, source census authentication and backend codegen
refinement remain separate gates. No guest parity claim.

Run cargo test --locked --test mir_wait_census_v1; run the repository's
full locked suite, formatting and lint before promotion. The synthetic
fixtures are not backend tests. Track spec #758's forward-progress targets
as NOT_EXECUTED until the applicable producer and generated guest run.
