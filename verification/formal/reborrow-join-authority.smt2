; Research-only: parent access after reborrow on multiple reachable predecessors.
; Whole-owner loans; authenticated parent identity, mutability and child census.
; Does not authorize CFG lowering, projections, cyclic reborrows or guest access.
(set-logic QF_LIA)
(declare-const r Bool)
(declare-const p Bool)
(declare-const m Bool)
(declare-const n Int)
(declare-const s Bool)
(declare-const q Bool)
(declare-const k Bool)
(declare-const c Int)
(declare-const write Bool)
(define-fun valid ((live Bool) (mut Bool) (children Int)) Bool
  (and (>= children 0) (=> mut live) (=> (> children 0) live)))
(assert (valid p m n))
(assert (valid q k c))
(define-fun permit ((live Bool) (mut Bool) (children Int)) Bool
  (and live (= children 0) (or (not write) mut)))
; Reachability is separate from a live parent with no children.
(define-fun reachable () Bool (or r s))
(define-fun must-parent () Bool (and (=> r p) (=> s q)))
(define-fun must-mut () Bool (and (=> r m) (=> s k)))
(define-fun may-child () Bool (or (and r (> n 0)) (and s (> c 0))))
(define-fun grant () Bool
  (and reachable must-parent (not may-child) (or (not write) must-mut)))
(define-fun concrete () Bool
  (and reachable (=> r (permit p m n)) (=> s (permit q k c))))
; 1: exact universal authority for the two-path abstraction.
(push)(assert (distinct grant concrete))(check-sat)(pop)
; 2: no reachable predecessor, no authority (avoid vacuous grant).
(push)(assert (not r))(assert (not s))(assert grant)(check-sat)(pop)
; 3: unreachable predecessor cannot affect a reachable predecessor's grant.
(push)(assert r)(assert (not s))(assert (distinct grant (permit p m n)))(check-sat)(pop)
; 4: any reachable child freezes the parent, even for reads.
(push)(assert r)(assert (> n 0))(assert grant)(check-sat)(pop)
; 5: ending just one of multiple children cannot restore authority.
(push)(assert r)(assert (> n 1))(assert (permit p m (- n 1)))(check-sat)(pop)
; 6: inductive fold step for arbitrary predecessor count. Prefix summary
; stores existential reachability, universal parent and mutability, and
; existential child. `all-ok` is the concrete prefix's universal result.
(declare-const seen Bool)
(declare-const all-parent Bool)
(declare-const all-mut Bool)
(declare-const any-child Bool)
(declare-const all-ok Bool)
(define-fun prefix-ok () Bool
  (and all-parent (not any-child) (or (not write) all-mut)))
(define-fun next-grant () Bool
  (and (or seen r) (and all-parent (=> r p))
       (not (or any-child (and r (> n 0))))
       (or (not write) (and all-mut (=> r m)))))
(push)
(assert (= all-ok prefix-ok))
(assert (distinct next-grant (and (or seen r) all-ok (=> r (permit p m n)))))
(check-sat)(pop)
; 7: empty-prefix identity for the fold (grant still needs reachability).
(push)
(assert (not seen))(assert all-parent)(assert all-mut)(assert (not any-child))
(assert (distinct next-grant (and r (permit p m n))))
(check-sat)(pop)
; 8: mutant using MUST-child instead of MAY-child can grant too early.
(push)(assert r)(assert s)(assert p)(assert q)(assert (= n 0))(assert (> c 0))
(assert (not write))(assert (not (and (> n 0) (> c 0))))(assert (not grant))
(check-sat)(pop)
; 9: mutant using MAY-parent rather than MUST-parent grants stale parent.
(push)(assert r)(assert s)(assert p)(assert (not q))(assert (= n 0))(assert (= c 0))
(assert (not write))(assert (not grant))(check-sat)(pop)
; 10: mutant using MAY-mut rather than MUST-mut escalates shared authority.
(push)(assert r)(assert s)(assert p)(assert q)(assert m)(assert (not k))
(assert (= n 0))(assert (= c 0))(assert write)(assert (not grant))(check-sat)(pop)
; 11: nonvacuity: all reachable predecessors have released their children.
(push)(assert r)(assert s)(assert p)(assert q)(assert m)(assert k)
(assert (= n 0))(assert (= c 0))(assert write)(assert grant)(check-sat)(pop)
