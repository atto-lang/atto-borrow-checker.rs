(set-logic QF_LIA)
; One arbitrary resource generation, abstract lifecycle, not runtime refinement.
; 0 unissued, 1 live, 2 pending, 3 destroyed, 4 transferred.
(declare-const loc Int) (declare-const slot Int)
(declare-const generation Int) (declare-const frame Int)
(declare-const ackGen Int) (declare-const ackFrame Int)
(declare-const dest Int) (declare-const op Int) (declare-const unwind Bool)
(assert (and (<= 0 loc 4) (> generation 0) (> frame 0)))
(assert (= (= loc 1) (> slot 0)))
; Commands that affect the tracked generation; 0 acquire, 1 move,
; 2 commit transfer, 3 begin explicit drop, 4 begin unwind drop,
; 5 acknowledge, 6 cancel. Destination availability is an assumption.
(define-fun enabled () Bool
 (or (and (= op 0) (= loc 0) (not unwind) (> dest 0))
     (and (= op 1) (= loc 1) (not unwind) (> dest 0) (distinct slot dest))
     (and (= op 2) (= loc 1) (not unwind))
     (and (= op 3) (= loc 1) (not unwind))
     (and (= op 4) (= loc 1) unwind)
     (and (= op 5) (= loc 2) (= ackGen generation) (= ackFrame frame))
     (= op 6)))
(define-fun nextLoc () Int
 (ite (= op 0) 1 (ite (= op 2) 4 (ite (or (= op 3) (= op 4)) 2 (ite (= op 5) 3 loc)))))
(define-fun nextSlot () Int
 (ite (or (= op 0) (= op 1)) dest (ite (or (= op 2) (= op 3) (= op 4)) 0 slot)))
(define-fun nextUnwind () Bool (or unwind (= op 6)))
; Inductive lifecycle and slot invariant.
(push) (assert enabled) (assert (not (and (<= 0 nextLoc 4) (= (= nextLoc 1) (> nextSlot 0))))) (check-sat) (pop)
; Terminal generations cannot be revived or change responsibility.
(push) (assert enabled) (assert (or (= loc 3) (= loc 4))) (assert (distinct nextLoc loc)) (check-sat) (pop)
; Acknowledgment must identify this exact pending generation and frame.
(push) (assert enabled) (assert (= op 5)) (assert (or (distinct loc 2) (distinct ackGen generation) (distinct ackFrame frame))) (check-sat) (pop)
; Cancellation cannot drop or otherwise change a pending identity.
(push) (assert enabled) (assert (= op 6)) (assert (= loc 2)) (assert (or (distinct nextLoc 2) (not nextUnwind))) (check-sat) (pop)
; A resource can become destroyed only via an acknowledgment.
(push) (assert enabled) (assert (distinct loc 3)) (assert (= nextLoc 3)) (assert (distinct op 5)) (check-sat) (pop)
; Unwind never admits acquisition or move or committed transfer.
(push) (assert enabled) (assert unwind) (assert (<= 0 op 2)) (check-sat) (pop)
; Mutant: ignore frame in acknowledgment; foreign acknowledgment exists.
(push) (assert (= loc 2)) (assert (= ackGen generation)) (assert (distinct ackFrame frame)) (check-sat) (pop)
; Mutant: cancellation clears pending ownership without acknowledgment.
(push) (assert (= loc 2)) (assert (= op 6)) (assert enabled) (assert (distinct nextLoc 3)) (check-sat) (pop)
; Positive control: matching acknowledgment after cancellation is enabled.
(push) (assert (= loc 2)) (assert unwind) (assert (= op 5)) (assert enabled) (assert (= nextLoc 3)) (check-sat) (pop)
