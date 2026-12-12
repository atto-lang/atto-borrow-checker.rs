(set-logic QF_LIA)
; Abstract counts, arbitrary nonnegative integers; not Rust refinement.
; Each acquisition is live, pending physical destruction, destroyed, or sent.
(declare-const a Int) (declare-const l Int) (declare-const p Int)
(declare-const d Int) (declare-const s Int) (declare-const u Bool)
(declare-const k Int)
(define-fun inv ((a Int)(l Int)(p Int)(d Int)(s Int)) Bool
  (and (>= a 0) (>= l 0) (<= 0 p 1) (>= d 0) (>= s 0)
       (= a (+ l p d s))))
(assert (inv a l p d s))
; 0 acquire, 1 move, 2 transfer, 3 explicit drop, 4 unwind pop, 5 ack.
(define-fun enabled () Bool
  (or (and (not u) (= p 0) (or (= k 0) (= k 1)))
      (and (not u) (= p 0) (> l 0) (or (= k 2) (= k 3)))
      (and u (= k 4) (= p 0) (> l 0))
      (and (= k 5) (= p 1))))
(define-fun na () Int (+ a (ite (= k 0) 1 0)))
(define-fun nl () Int (+ l (ite (= k 0) 1 (ite (or (= k 2) (= k 3) (= k 4)) (- 1) 0))))
(define-fun np () Int (ite (or (= k 3) (= k 4)) 1 (ite (= k 5) 0 p)))
(define-fun nd () Int (+ d (ite (= k 5) 1 0)))
(define-fun ns () Int (+ s (ite (= k 2) 1 0)))
; Inductive preservation, including arbitrary initial counts.
(push) (assert enabled) (assert (not (inv na nl np nd ns))) (check-sat) (pop)
; Only a physical acknowledgement increases destroyed count.
(push) (assert enabled) (assert (not (= k 5))) (assert (> nd d)) (check-sat) (pop)
; Only committed transfer increases the sent count.
(push) (assert enabled) (assert (not (= k 2))) (assert (> ns s)) (check-sat) (pop)
; Unwind cannot acquire, move, transfer, or initiate an explicit drop.
(push) (assert u) (assert enabled) (assert (<= 0 k 3)) (check-sat) (pop)
; Each non-stuttering unwind pop/ack decreases 2*l+p+1 by exactly one.
(push) (assert u) (assert enabled)
(assert (not (= (+ (* 2 nl) np 1) (- (+ (* 2 l) p 1) 1)))) (check-sat) (pop)
; Retirement requires no pending or live resources; all are accounted for.
(push) (assert (= l 0)) (assert (= p 0)) (assert (not (= a (+ d s)))) (check-sat) (pop)
; Mutant: acknowledge without clearing pending; conservation fails.
(push) (assert (= k 5)) (assert enabled) (assert (not (inv na nl p nd ns))) (check-sat) (pop)
; Mutant: a premature retirement with live resources can lose obligations.
(push) (assert (> l 0)) (assert (= p 0)) (assert (not (= a (+ d s)))) (check-sat) (pop)
; Positive control: a legitimate acquisition from the empty state exists.
(push) (assert (= a 0)) (assert (not u)) (assert (= k 0)) (assert enabled)
(assert (inv na nl np nd ns)) (check-sat) (pop)
