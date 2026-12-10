; Pointwise history union for equal-live-state DAG joins.
; Each bit represents an authenticated, globally unique loan identity.
; The checker separately enforces a finite global definition census.
(set-logic QF_UF)
(declare-const live Bool)
(declare-const a Bool)
(declare-const b Bool)
(declare-const c Bool)
(declare-const defined Bool)
(assert (and (=> live a) (=> live b)))
(assert (and (=> a defined) (=> b defined)))
(define-fun history () Bool (or a b))
; Retained history contains all live IDs.
(push)(assert live)(assert (not history))(check-sat)(pop)
; Neither predecessor's retired identity may be forgotten.
(push)(assert (or a b))(assert (not history))(check-sat)(pop)
; No identity outside the global definition census can appear.
(push)(assert history)(assert (not defined))(check-sat)(pop)
; A history-based fresh-ID decision implies freshness on both paths.
(push)(assert (not history))(assert (not (and (not a) (not b))))(check-sat)(pop)
; Order and grouping do not change the accumulated history.
(push)(assert (distinct (or a b) (or b a)))(check-sat)(pop)
(push)(assert (distinct (or (or a b) c) (or a (or b c))))(check-sat)(pop)
; Mutant intersection forgets a previously allocated identity.
(push)(assert a)(assert (not b))(assert (not (and a b)))(assert history)(check-sat)(pop)
; Nonvacuity: a dead ID can be remembered without granting live authority.
(push)(assert (not live))(assert a)(assert history)(check-sat)(pop)
