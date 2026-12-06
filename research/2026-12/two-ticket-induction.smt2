; Research model only: two distinct escrow tickets, atomic resolution.
; 0 = escrow, 1 = sender (abort), 2 = receiver (commit).
; No claim about runtime memory ordering, allocation identity or liveness.
(set-logic QF_LIA)
(declare-const a Int)
(declare-const b Int)
(declare-const r Int)
(declare-const s Int)
(define-fun valid ((x Int)) Bool (and (<= 0 x) (<= x 2)))
(define-fun resolution ((x Int)) Bool (or (= x 1) (= x 2)))
(define-fun step ((x Int) (choice Int)) Int (ite (= x 0) choice x))
(assert (and (valid a) (valid b) (resolution r) (resolution s)))
; Resolution keeps both locations valid.
(push)
(assert (not (and (valid (step a r)) (valid b))))
(check-sat)
(pop)
; A resolved ticket is absorbing, including opposite repeated resolution.
(push)
(assert (resolution a))
(assert (distinct (step a r) a))
(check-sat)
(pop)
; Distinct ticket operations commute (ordered pair of locations).
; A then B: (step a r, step b s); B then A: same independent updates.
(push)
(define-fun a-first-a () Int (step a r))
(define-fun a-first-b () Int b)
(define-fun b-first-a () Int a)
(define-fun b-first-b () Int (step b s))
(assert (or (distinct a-first-a (step b-first-a r))
            (distinct (step a-first-b s) b-first-b)))
(check-sat)
(pop)
; Negative control: a faulty operation on A also resolves pending B.
(push)
(assert (= b 0))
(assert (distinct (step b r) b))
(check-sat)
(pop)
; Nonvacuity: distinct outcomes on two pending tickets are reachable.
(push)
(assert (and (= a 0) (= b 0) (= r 1) (= s 2)))
(assert (and (= (step a r) 1) (= (step b s) 2)))
(check-sat)
(pop)
