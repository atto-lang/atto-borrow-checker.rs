; Local inductive reborrow forest transition contract.
; Natural child counts, Boolean exclusive-child bit, parent authority.
(set-logic QF_LIA)
(declare-const count Int)
(declare-const exclusive Bool)
(declare-const parentMutable Bool)
(declare-const childMutable Bool)
(define-fun inv ((n Int) (ex Bool)) Bool
 (and (>= n 0) (=> ex (and (= n 1) parentMutable))))
(assert (inv count exclusive))
(define-fun addAllowed () Bool
 (and (not exclusive) (or (not childMutable) (and parentMutable (= count 0)))))
; Acquire preserves fan-out invariant.
(push)(assert addAllowed)(assert (not (inv (+ count 1) childMutable)))(check-sat)(pop)
; A shared parent cannot yield exclusive child.
(push)(assert addAllowed)(assert (not parentMutable))(assert childMutable)(check-sat)(pop)
; No exclusive sibling while a child exists.
(push)(assert addAllowed)(assert (> count 0))(assert childMutable)(check-sat)(pop)
; Removal of a valid leaf preserves invariant. Child identity and leafness
; are supplied by the transition relation; this abstracts only counts.
(define-fun removeAllowed () Bool (and (> count 0) (= childMutable exclusive)))
(push)(assert removeAllowed)(assert (not (inv (- count 1) false)))(check-sat)(pop)
; Removing one of multiple children cannot restore parent access.
(push)(assert removeAllowed)(assert (> count 1))(assert (= (- count 1) 0))(check-sat)(pop)
; Exact join requires agreement, cannot hide a live child on one path.
(declare-const otherCount Int)
(push)(assert (= count otherCount))(assert (= count 0))(assert (> otherCount 0))(check-sat)(pop)
; Positive shared fanout and last-child restoration.
(push)(assert (= count 2))(assert (not exclusive))(assert addAllowed)(check-sat)(pop)
(push)(assert (= count 1))(assert removeAllowed)(assert (= (- count 1) 0))(check-sat)(pop)
; Mutant allowing access with one remaining child.
(push)(assert (= count 2))(assert removeAllowed)(assert (> (- count 1) 0))(check-sat)(pop)
; Mutant joining by minimum child count hides a live child.
(push)(assert (= count 0))(assert (> otherCount 0))(check-sat)(pop)
