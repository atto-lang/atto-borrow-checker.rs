; Abstract equality-checked CFG edges, not source extraction or runtime proof.
(set-logic ALL)
(declare-datatypes () ((State (mk (owner Int) (actor Int) (domain Int) (kind Int) (boxes Int) (issued Int)))))
(declare-const h State)
(declare-const s State)
(declare-const t State)
(define-fun valid ((x State)) Bool
  (and (> (owner x) 0) (> (actor x) 0) (> (domain x) 0)
       (<= 0 (kind x)) (<= (kind x) 5) (>= (boxes x) 0)
       (>= (issued x) (owner x))))
(define-fun visible-eq ((x State) (y State)) Bool
  (and (= (owner x) (owner y)) (= (actor x) (actor y))
       (= (domain x) (domain y)) (= (kind x) (kind y))
       (= (boxes x) (boxes y))))
(declare-const a Int)
(declare-const d Int)
(define-fun local-view ((x State) (a Int) (d Int)) Bool
  (and (valid x) (= a (actor x)) (= d (domain x))))
; Base preservation, two-edge composition, handle history, actor and domain.
(push) (assert (and (valid h) (= h s) (not (valid s)))) (check-sat) (pop)
(push) (assert (and (= h s) (= s t) (distinct h t))) (check-sat) (pop)
(push) (assert (and (= h s) (distinct (issued h) (issued s)))) (check-sat) (pop)
(push) (assert (and (local-view h a d) (distinct a (actor h)))) (check-sat) (pop)
(push) (assert (and (local-view h a d) (distinct d (domain h)))) (check-sat) (pop)
; Negative controls: omit history, omit backedge equality, omit domain check.
(push) (assert (and (valid h) (valid s) (visible-eq h s) (distinct (issued h) (issued s)))) (check-sat) (pop)
(push) (assert (and (valid h) (valid s) (distinct (owner h) (owner s)))) (check-sat) (pop)
(push) (assert (and (valid h) (= a (actor h)) (> d 0) (distinct d (domain h)))) (check-sat) (pop)
