# Repository AI agent instructions

**Atto agent references** · [atto-root-prompt.md](https://gist.github.com/ORESoftware/5651b3aa82d77a4c41c7842771c267d0) · [atto-lang.md](https://gist.github.com/ORESoftware/cc7f76c0b74192c8101853693ad08cf5)


<!-- org-merge-review-policy:begin -->
> **Agent/PR governance (single trusted owner):** Follow [atto-lang's canonical AGENTS.md](https://github.com/atto-lang/.github/blob/main/AGENTS.md). For any **Ready** PR, **one** independently authenticated GitHub APPROVED review from **either** `the1mills` or `ORESoftware` is sufficient, never both and never additional AI reviews; the author cannot self-approve. Retain that approval after routine PR pushes, merges from `main`, or the passage of 72 hours, 10 days or longer; only a genuinely dismissed/revoked approval or an actually enforced stronger GitHub protection changes the gate. **Drafts:** after 72 hours of the current genuine Draft cycle automatically mark Ready **only** when exact-current-head material CI really passed, the security gate is clear, and no `keep-as-draft`, `not-ready`, or `keep-draft` label applies. Recheck labels and head immediately before promotion. No Ready-cycle age exempts any PR from the one trusted independent owner, passing tests, conflict resolution, **all-Ready pre-merge overlapping-PR audit**, branch protection and CODEOWNER requirements. Never falsify reviews/statuses or manipulate Draft cycles. Reconcile mapped legacy Oreslang PRs before duplicate work.
<!-- org-merge-review-policy:end -->

<!-- org-zero-step-ci-recovery:begin -->
> **MANDATORY ZERO-STEP CI RECOVERY (every PR and agent run):** Failed/cancelled Actions with zero actual steps, `steps=null`/`[]`, or no runner admission are **NOT_EXECUTED**, not compiler failures or passes. If the source org is out of Actions minutes, immediately look for a **different org with an authorized private carrier and available Actions capacity**; prove capacity using a source-free, stepful run. Private source **cannot** be checked out by the carrier's cross-org `GITHUB_TOKEN`: never provide PATs/tokens or secrets. **Only after authenticated independent authorization of exact source head/tree and destination owner/repo ID, readers, retention, and effective source export guard**, copy the Git tree through the GitHub connector to a temporary branch within that private carrier. Verify **every blob SHA, path, mode and complete root tree SHA** before stepful tests; carrier uses its **own local token and minutes**. **Explicit export DENIED/unapproved overrides this workflow: NO MIRROR, escalate.** Record source/carrier SHA, actual runner steps/results, and remaining `NOT_VERIFIED` coverage; never bypass reviews, protected main, or source policy. See [canonical mandatory zero-step runbook](https://github.com/atto-lang/.github/blob/main/governance/ci-zero-step-recovery.md).
<!-- org-zero-step-ci-recovery:end -->


## AI authorship and model provenance

Follow the [canonical AttoLang policy](https://github.com/atto-lang/.github/blob/main/AGENTS.md#ai-authorship-and-model-provenance) on every AI-created or AI-assisted change.

- End each AI-assisted commit message with a blank line and these Git trailers, one per line. Replace placeholders with runtime-reported values. Use `unknown` for unavailable fields. Never infer a model from an account, tool, writing style or requested alias.

```text
AI-Participation: <assisted|generated>
AI-Assisted: true
AI-Provider: <provider>
AI-Model: <exact-model-id>
AI-Agent: <agent-or-harness>
AI-Role: <contribution>
AI-Attribution: self-reported
```

- Use `generated` for agent-authored changes and `assisted` for human-authored changes with material AI help. Human-only work may declare `none` without model fields. Missing evidence means unknown. Prefer trusted launcher or provider records to self-identification.
- In every PR you open or update, maintain an **AI provenance** section listing each contributor's provider, model, agent, role and evidence level. Distinguish who opened the PR from who wrote, tested, reviewed or integrated the change. Include a JSON object between `<!-- ai-provenance:start -->` and `<!-- ai-provenance:end -->` with `schema_version: 1`, `participation` and an `agents` array of provider, model, agent, role and attribution records. Include subagents. Identify your model in AI reviews separately.
- Apply the corresponding lowercase PR labels `ai:<participation>`, `ai-provider:<provider>`, `model:<model>`, `agent:<agent>`, `ai-role:<role>` and `provenance:self-reported`. Use `authorship:multi-model` for multiple contributing models. Never use review or approval labels for authorship. Preserve other contributors' labels and all governance holds. If labels are unavailable or unauthorized, record the missing labels in the PR and report the gap.
- Preserve attribution through amendments, rebases, cherry-picks, conflict resolution and squash merges. Retain each contributor's role and add your own. Never claim verified identity without independent evidence. Keep human Git identities intact and omit secrets, private prompts and sensitive identifiers. Attribution never substitutes for tests or approvals.
