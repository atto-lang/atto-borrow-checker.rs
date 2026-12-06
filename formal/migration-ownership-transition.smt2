; Abstract single-place ownership state. Not production checker refinement.
(set-logic QF_LIA)
(declare-const live Bool)
(declare-const shared Int)
(declare-const exclusive Bool)
; Actions: 0 read, 1 shared borrow, 2 exclusive borrow, 3 end shared,
; 4 end exclusive, 5 move/drop, 6 initialize.
(declare-const op Int)
(define-fun invariant ((l Bool) (s Int) (e Bool)) Bool
  (and (<= 0 s) (<= s 2) (=> e (and l (= s 0))) (=> (not l) (and (= s 0) (not e)))))
(define-fun admitted () Bool
  (or (and (= op 0) live (not exclusive))
      (and (= op 1) live (not exclusive) (< shared 2))
      (and (= op 2) live (not exclusive) (= shared 0))
      (and (= op 3) (> shared 0))
      (and (= op 4) exclusive)
      (and (= op 5) live (= shared 0) (not exclusive))
      (and (= op 6) (not live))))
(define-fun next-live () Bool (ite (= op 5) false (ite (= op 6) true live)))
(define-fun next-shared () Int (ite (= op 1) (+ shared 1) (ite (= op 3) (- shared 1) shared)))
(define-fun next-exclusive () Bool (ite (= op 2) true (ite (= op 4) false exclusive)))
(assert (invariant live shared exclusive))
; Inductive preservation for every admitted action.
(push)(assert admitted)(assert (not (invariant next-live next-shared next-exclusive)))(check-sat)(pop)
; Reads cannot use moved/dropped storage or conflict with exclusive loan.
(push)(assert admitted)(assert (= op 0))(assert (or (not live) exclusive))(check-sat)(pop)
; A move cannot coexist with a loan.
(push)(assert admitted)(assert (= op 5))(assert (or (> shared 0) exclusive))(check-sat)(pop)
; Exclusive acquisition cannot overlap shared/exclusive loans.
(push)(assert admitted)(assert (= op 2))(assert (or (> shared 0) exclusive))(check-sat)(pop)
; All seven actions have at least one admitted state (non-vacuity).
(push)(assert admitted)(assert (= op 0))(check-sat)(pop)
(push)(assert admitted)(assert (= op 1))(check-sat)(pop)
(push)(assert admitted)(assert (= op 2))(check-sat)(pop)
(push)(assert admitted)(assert (= op 3))(check-sat)(pop)
(push)(assert admitted)(assert (= op 4))(check-sat)(pop)
(push)(assert admitted)(assert (= op 5))(check-sat)(pop)
(push)(assert admitted)(assert (= op 6))(check-sat)(pop)
; Negative controls: removing either admission guard breaks invariant.
(push)(assert live)(assert (> shared 0))(assert (= op 2))(assert (not (invariant next-live next-shared next-exclusive)))(check-sat)(pop)
(push)(assert live)(assert exclusive)(assert (= op 5))(assert (not (invariant next-live next-shared next-exclusive)))(check-sat)(pop)
