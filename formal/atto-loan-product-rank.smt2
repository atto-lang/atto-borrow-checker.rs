; AttoLang research-only proof obligations for the independent-loan rank.
; No origin inference, compiler lowering,
; runtime soundness, or scheduler fairness claim.
; Run: z3 -smt2 atto-loan-product-rank.smt2
; Expected: five UNSAT obligations followed by two SAT controls.
(set-logic QF_LIA)
(declare-const am Bool)
(declare-const au Bool)
(declare-const bm Bool)
(declare-const bu Bool)
(declare-const old Int)
(declare-const new Int)
(declare-const prior-changed Bool)
(declare-const cap Int)
(declare-const count Int)
(declare-const potential Int)
(declare-const next-potential Int)
(define-fun valid ((may Bool) (must Bool)) Bool (=> must may))
(define-fun amb ((may Bool) (must Bool)) Int (ite (and may (not must)) 1 0))
(define-fun jm () Bool (or am bm))
(define-fun ju () Bool (and au bu))
(define-fun changed () Bool (or (distinct am jm) (distinct au ju)))
(define-fun a-rank () Int (amb am au))
(define-fun j-rank () Int (amb jm ju))
(assert (and (valid am au) (valid bm bu)))
; 1. The rank contribution of a reachable bit never decreases at join.
(push)
(assert (< j-rank a-rank))
(check-sat)
(pop)
; 2. Every strict bit change increases its ambiguity contribution.
(push)
(assert changed)
(assert (<= j-rank a-rank))
(check-sat)
(pop)
; 3. Inductive step for an arbitrary prefix of independent bits.
; Start with both prefix sums 0 and prior-changed=false. Assuming the
; prefix invariant, appending this bit preserves it, including strictness.
(push)
(assert (<= old new))
(assert (=> prior-changed (< old new)))
(assert (not (and (<= (+ old a-rank) (+ new j-rank))
                  (=> (or prior-changed changed)
                      (< (+ old a-rank) (+ new j-rank))))))
(check-sat)
(pop)
; 4. First reachability update (bottom -> reachable) consumes rank.
(push)
(assert (>= new 0))
(assert (not (< 0 (+ 1 new))))
(check-sat)
(pop)
; 5. Inductive step: number of strict global updates cannot exceed rank.
; Start with zero count and potential. Each strict update consumes at
; least one rank unit; cap denotes P*(L+1), supplied by the product bound.
(push)
(assert (and (<= 0 count) (<= count potential) (<= potential cap)))
(assert (and (< potential next-potential) (<= next-potential cap)))
(assert (not (and (<= (+ count 1) next-potential)
                  (<= (+ count 1) cap))))
(check-sat)
(pop)
; 6. Nonvacuity: reachable absent/present join becomes ambiguous.
(push)
(assert (and (not am) (not au) bm bu))
(assert (and changed (= a-rank 0) (= j-rank 1)))
(check-sat)
(pop)
; 7. Negative control: ignoring strict progress permits an extra update
; even after reaching the cap.
(push)
(assert (and (= cap 1) (= count cap) (= potential cap)
             (= next-potential potential)))
(assert (> (+ count 1) cap))
(check-sat)
(pop)
