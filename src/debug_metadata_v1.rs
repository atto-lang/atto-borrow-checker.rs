//! Static compile-time debug metadata emitter (`atto.debug.metadata.v1`).
//!
//! Emits zero-runtime-overhead ownership, copy-disposition, reclamation, and
//! borrow-interval sidecar tables directly from a verified V0 `Program` and
//! `Proof`, consumable by `atto-debugger.rs` without adding any per-object
//! heap headers or runtime probe overhead in release builds.
//!
//! Dependency-free and fail-closed: unverified CFGs are rejected before any
//! metadata is emitted.
#![forbid(unsafe_code)]

use crate::{verify, BlockId, BorrowKind as CfgBorrowKind, Diagnostic, Op, OwnerId, Program};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Canonical schema identifier matching `atto-common-source/contracts/debug-metadata-v1.schema.json`
/// and `atto-debugger.rs/proto/src/semantic.rs`.
pub const ATTO_DEBUG_METADATA_SCHEMA: &str = "atto.debug.metadata.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyDisposition {
    OriginalAllocation,
    Moved,
    ExplicitCopy,
    ExplicitDeepCopy,
    CopyElidedByCompiler,
}

impl CopyDisposition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OriginalAllocation => "original_allocation",
            Self::Moved => "moved",
            Self::ExplicitCopy => "explicit_copy",
            Self::ExplicitDeepCopy => "explicit_deep_copy",
            Self::CopyElidedByCompiler => "copy_elided_by_compiler",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReclamationPlan {
    CompilerManagedDrop {
        drop_site_file: String,
        drop_site_line: u32,
    },
    ArenaBulkFree {
        arena_id: u64,
    },
    SharedRefCountZero,
    ManagedRuntimeGc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugBorrowKind {
    SharedRead,
    ExclusiveWrite,
    SharedImmutableCrossActor,
}

impl DebugBorrowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SharedRead => "shared_read",
            Self::ExclusiveWrite => "exclusive_write",
            Self::SharedImmutableCrossActor => "shared_immutable_cross_actor",
        }
    }
}

/// Bookkeeping row for a loan active while emitting static debug metadata:
/// owner, borrow kind, defining PC, optional site file/line, and reason text.
type ActiveLoanEntry = (
    OwnerId,
    DebugBorrowKind,
    u64,
    Option<String>,
    Option<u32>,
    String,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticAllocationSite {
    pub site_id: u32,
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub type_name: String,
    pub copy_disposition: CopyDisposition,
    pub reclamation: ReclamationPlan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticBorrowInterval {
    pub pc_start: u64,
    pub pc_end: u64,
    pub allocation_site_id: u32,
    pub kind: DebugBorrowKind,
    pub reason: String,
    pub site_file: Option<String>,
    pub site_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticDebugMetadata {
    pub schema: String,
    pub source_sha256: String,
    pub compiler_backend: String,
    pub allocation_sites: Vec<StaticAllocationSite>,
    pub borrow_intervals: Vec<StaticBorrowInterval>,
}

/// Optional source-level metadata supplied by the compiler frontend for an `OwnerId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerSourceInfo {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub type_name: String,
    /// Set by compiler copy-elision pass when a logical `copy!` was elided to a move.
    pub copy_elided: bool,
}

/// Source location and lowered PC for a specific `(BlockId, op_index)` in the CFG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpDebugInfo {
    pub file: String,
    pub line: u32,
    pub pc: u64,
    pub label: Option<String>,
}

/// Inputs for emitting `atto.debug.metadata.v1` from a verified CFG.
#[derive(Debug, Clone)]
pub struct EmitContext {
    pub source_sha256: String,
    pub compiler_backend: String,
    pub default_file: String,
    pub managed_runtime_gc: bool,
    pub owner_info: BTreeMap<OwnerId, OwnerSourceInfo>,
    pub op_info: BTreeMap<(BlockId, usize), OpDebugInfo>,
}

impl EmitContext {
    pub fn new(
        source_sha256: impl Into<String>,
        compiler_backend: impl Into<String>,
        default_file: impl Into<String>,
    ) -> Self {
        Self {
            source_sha256: source_sha256.into(),
            compiler_backend: compiler_backend.into(),
            default_file: default_file.into(),
            managed_runtime_gc: false,
            owner_info: BTreeMap::new(),
            op_info: BTreeMap::new(),
        }
    }
}

/// Verify `program` with the canonical V0 borrow checker and emit its static
/// `atto.debug.metadata.v1` sidecar table. Fails closed on any borrow error.
pub fn emit_static_debug_metadata(
    program: &Program,
    ctx: &EmitContext,
) -> Result<StaticDebugMetadata, Diagnostic> {
    let proof = verify(program)?;

    let mut site_by_owner: BTreeMap<OwnerId, StaticAllocationSite> = BTreeMap::new();
    let mut active_loans: BTreeMap<u32, ActiveLoanEntry> = BTreeMap::new();
    let mut borrow_intervals = Vec::new();
    let mut exit_return_loc: BTreeMap<BlockId, (String, u32)> = BTreeMap::new();

    // Deterministic synthetic PC counter when caller doesn't supply lowered PCs.
    let mut synthetic_pc: u64 = 0x1000;

    let mut blocks: Vec<&crate::Block> = program.blocks.iter().collect();
    blocks.sort_by_key(|b| b.id);

    for block in blocks {
        for (idx, op) in block.operations.iter().enumerate() {
            let op_dbg = ctx.op_info.get(&(block.id, idx));
            let pc = op_dbg.map(|d| d.pc).unwrap_or_else(|| {
                let p = synthetic_pc;
                synthetic_pc += 4;
                p
            });
            let op_file = op_dbg
                .map(|d| d.file.clone())
                .unwrap_or_else(|| ctx.default_file.clone());
            let op_line = op_dbg.map(|d| d.line).unwrap_or(0);

            match *op {
                Op::Init { owner, .. } => {
                    site_by_owner.insert(
                        owner,
                        build_site(
                            owner,
                            CopyDisposition::OriginalAllocation,
                            ctx,
                            &op_file,
                            op_line,
                        ),
                    );
                }
                Op::Move { into, .. } => {
                    let disp = if ctx.owner_info.get(&into).is_some_and(|i| i.copy_elided) {
                        CopyDisposition::CopyElidedByCompiler
                    } else {
                        CopyDisposition::Moved
                    };
                    site_by_owner.insert(into, build_site(into, disp, ctx, &op_file, op_line));
                }
                Op::Copy { into, .. } => {
                    site_by_owner.insert(
                        into,
                        build_site(into, CopyDisposition::ExplicitCopy, ctx, &op_file, op_line),
                    );
                }
                Op::DeepCopy { into, .. } => {
                    site_by_owner.insert(
                        into,
                        build_site(
                            into,
                            CopyDisposition::ExplicitDeepCopy,
                            ctx,
                            &op_file,
                            op_line,
                        ),
                    );
                }
                Op::Freeze { into, .. } => {
                    site_by_owner.insert(
                        into,
                        build_site(into, CopyDisposition::Moved, ctx, &op_file, op_line),
                    );
                }
                Op::Drop { owner } => {
                    if let Some(site) = site_by_owner.get_mut(&owner) {
                        if !ctx.managed_runtime_gc {
                            site.reclamation = ReclamationPlan::CompilerManagedDrop {
                                drop_site_file: op_file.clone(),
                                drop_site_line: op_line,
                            };
                        }
                    }
                }
                Op::PublishFrozen { owner, .. } => {
                    if let Some(site) = site_by_owner.get_mut(&owner) {
                        if !ctx.managed_runtime_gc {
                            site.reclamation = ReclamationPlan::SharedRefCountZero;
                        }
                    }
                }
                Op::PromoteGuarded { owner, region } => {
                    if let Some(site) = site_by_owner.get_mut(&owner) {
                        if !ctx.managed_runtime_gc {
                            site.reclamation = ReclamationPlan::ArenaBulkFree {
                                arena_id: region as u64,
                            };
                        }
                    }
                }
                Op::Borrow { owner, loan, kind } => {
                    let dbg_kind = match kind {
                        CfgBorrowKind::Shared => DebugBorrowKind::SharedRead,
                        CfgBorrowKind::Mutable => DebugBorrowKind::ExclusiveWrite,
                    };
                    let reason = op_dbg
                        .and_then(|d| d.label.clone())
                        .unwrap_or_else(|| match dbg_kind {
                            DebugBorrowKind::SharedRead => {
                                format!("shared borrow (loan #{loan}) active at {op_file}:{op_line}")
                            }
                            DebugBorrowKind::ExclusiveWrite => {
                                format!("exclusive mutable borrow (loan #{loan}) active at {op_file}:{op_line}")
                            }
                            DebugBorrowKind::SharedImmutableCrossActor => {
                                format!("shared immutable cross-actor borrow (loan #{loan})")
                            }
                        });
                    active_loans.insert(
                        loan,
                        (
                            owner,
                            dbg_kind,
                            pc,
                            Some(op_file.clone()),
                            Some(op_line),
                            reason,
                        ),
                    );
                }
                Op::EndBorrow { loan } => {
                    if let Some((owner, dbg_kind, pc_start, site_file, site_line, reason)) =
                        active_loans.remove(&loan)
                    {
                        borrow_intervals.push(StaticBorrowInterval {
                            pc_start,
                            pc_end: pc.max(pc_start),
                            allocation_site_id: owner,
                            kind: dbg_kind,
                            reason,
                            site_file,
                            site_line,
                        });
                    }
                }
                Op::Return => {
                    exit_return_loc.insert(block.id, (op_file.clone(), op_line));
                }
                _ => {}
            }
        }
    }

    // Apply implicit exit cleanup drop sites proven by `Proof::cleanup_by_exit`.
    if !ctx.managed_runtime_gc {
        for (exit_block, owners) in &proof.cleanup_by_exit {
            let (file, line) = exit_return_loc
                .get(exit_block)
                .cloned()
                .unwrap_or_else(|| (ctx.default_file.clone(), 0));
            for &owner in owners {
                if let Some(site) = site_by_owner.get_mut(&owner) {
                    site.reclamation = ReclamationPlan::CompilerManagedDrop {
                        drop_site_file: file.clone(),
                        drop_site_line: line,
                    };
                }
            }
        }
    }

    Ok(StaticDebugMetadata {
        schema: ATTO_DEBUG_METADATA_SCHEMA.to_string(),
        source_sha256: ctx.source_sha256.clone(),
        compiler_backend: ctx.compiler_backend.clone(),
        allocation_sites: site_by_owner.into_values().collect(),
        borrow_intervals,
    })
}

fn build_site(
    owner: OwnerId,
    copy_disposition: CopyDisposition,
    ctx: &EmitContext,
    fallback_file: &str,
    fallback_line: u32,
) -> StaticAllocationSite {
    let info = ctx.owner_info.get(&owner);
    let file = info
        .map(|i| i.file.clone())
        .unwrap_or_else(|| fallback_file.to_string());
    let line = info.map(|i| i.line).unwrap_or(fallback_line);
    let col = info.map(|i| i.col).unwrap_or(0);
    let type_name = info
        .map(|i| i.type_name.clone())
        .unwrap_or_else(|| format!("Owner#{owner}"));
    let reclamation = if ctx.managed_runtime_gc {
        ReclamationPlan::ManagedRuntimeGc
    } else {
        ReclamationPlan::CompilerManagedDrop {
            drop_site_file: file.clone(),
            drop_site_line: line,
        }
    };
    StaticAllocationSite {
        site_id: owner,
        file,
        line,
        col,
        type_name,
        copy_disposition,
        reclamation,
    }
}

impl StaticDebugMetadata {
    /// Serialize to canonical `atto.debug.metadata.v1` JSON (dependency-free).
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push('{');
        push_kv_str(&mut out, "schema", &self.schema, true);
        push_kv_str(&mut out, "source_sha256", &self.source_sha256, false);
        push_kv_str(&mut out, "compiler_backend", &self.compiler_backend, false);

        out.push_str(",\"allocation_sites\":[");
        for (i, s) in self.allocation_sites.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('{');
            let _ = write!(out, "\"site_id\":{}", s.site_id);
            push_kv_str(&mut out, "file", &s.file, false);
            let _ = write!(out, ",\"line\":{},\"col\":{}", s.line, s.col);
            push_kv_str(&mut out, "type_name", &s.type_name, false);
            push_kv_str(
                &mut out,
                "copy_disposition",
                s.copy_disposition.as_str(),
                false,
            );
            out.push_str(",\"reclamation\":");
            write_reclamation(&mut out, &s.reclamation);
            out.push('}');
        }
        out.push(']');

        out.push_str(",\"borrow_intervals\":[");
        for (i, iv) in self.borrow_intervals.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('{');
            let _ = write!(
                out,
                "\"pc_start\":{},\"pc_end\":{},\"allocation_site_id\":{}",
                iv.pc_start, iv.pc_end, iv.allocation_site_id
            );
            push_kv_str(&mut out, "kind", iv.kind.as_str(), false);
            push_kv_str(&mut out, "reason", &iv.reason, false);
            if let Some(f) = &iv.site_file {
                push_kv_str(&mut out, "site_file", f, false);
            }
            if let Some(l) = iv.site_line {
                let _ = write!(out, ",\"site_line\":{l}");
            }
            out.push('}');
        }
        out.push_str("]}");
        out
    }
}

fn write_reclamation(out: &mut String, plan: &ReclamationPlan) {
    out.push('{');
    match plan {
        ReclamationPlan::CompilerManagedDrop {
            drop_site_file,
            drop_site_line,
        } => {
            push_kv_str(out, "strategy", "compiler_managed_drop", true);
            push_kv_str(out, "drop_site_file", drop_site_file, false);
            let _ = write!(out, ",\"drop_site_line\":{drop_site_line}");
        }
        ReclamationPlan::ArenaBulkFree { arena_id } => {
            push_kv_str(out, "strategy", "arena_bulk_free", true);
            let _ = write!(out, ",\"arena_id\":{arena_id}");
        }
        ReclamationPlan::SharedRefCountZero => {
            push_kv_str(out, "strategy", "shared_ref_count_zero", true);
        }
        ReclamationPlan::ManagedRuntimeGc => {
            push_kv_str(out, "strategy", "managed_runtime_gc", true);
        }
    }
    out.push('}');
}

fn push_kv_str(out: &mut String, key: &str, val: &str, first: bool) {
    if !first {
        out.push(',');
    }
    push_json_str(out, key);
    out.push(':');
    push_json_str(out, val);
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, Traits};

    #[test]
    fn emits_sites_copy_elision_reclamation_and_borrow_intervals() {
        let program = Program {
            entry: 0,
            blocks: vec![Block {
                id: 0,
                operations: vec![
                    Op::Init {
                        owner: 1,
                        traits: Traits {
                            is_copy: false,
                            is_send: true,
                        },
                    },
                    Op::Move { from: 1, into: 2 },
                    Op::Borrow {
                        owner: 2,
                        loan: 10,
                        kind: CfgBorrowKind::Shared,
                    },
                    Op::Read { owner: 2 },
                    Op::EndBorrow { loan: 10 },
                    Op::Return,
                ],
                successors: vec![],
            }],
        };

        let mut ctx = EmitContext::new("deadbeef", "atto-source.llvm", "orders.atto");
        ctx.owner_info.insert(
            2,
            OwnerSourceInfo {
                file: "orders.atto".into(),
                line: 142,
                col: 17,
                type_name: "OrderPayload".into(),
                copy_elided: true,
            },
        );
        ctx.op_info.insert(
            (0, 2),
            OpDebugInfo {
                file: "orders.atto".into(),
                line: 155,
                pc: 0x401200,
                label: Some("borrowed immutably by audit_logger at orders.atto:155".into()),
            },
        );
        ctx.op_info.insert(
            (0, 4),
            OpDebugInfo {
                file: "orders.atto".into(),
                line: 160,
                pc: 0x4012a8,
                label: None,
            },
        );
        ctx.op_info.insert(
            (0, 5),
            OpDebugInfo {
                file: "orders.atto".into(),
                line: 198,
                pc: 0x401300,
                label: None,
            },
        );

        let meta = emit_static_debug_metadata(&program, &ctx).unwrap();
        assert_eq!(meta.schema, ATTO_DEBUG_METADATA_SCHEMA);
        assert_eq!(meta.allocation_sites.len(), 2);

        let moved = meta
            .allocation_sites
            .iter()
            .find(|s| s.site_id == 2)
            .unwrap();
        assert_eq!(moved.type_name, "OrderPayload");
        assert_eq!(
            moved.copy_disposition,
            CopyDisposition::CopyElidedByCompiler
        );
        assert_eq!(
            moved.reclamation,
            ReclamationPlan::CompilerManagedDrop {
                drop_site_file: "orders.atto".into(),
                drop_site_line: 198,
            }
        );

        assert_eq!(meta.borrow_intervals.len(), 1);
        assert_eq!(meta.borrow_intervals[0].pc_start, 0x401200);
        assert_eq!(meta.borrow_intervals[0].pc_end, 0x4012a8);
        assert_eq!(meta.borrow_intervals[0].kind, DebugBorrowKind::SharedRead);
        assert!(meta.borrow_intervals[0].reason.contains("audit_logger"));

        let json = meta.to_json();
        assert!(json.contains("\"schema\":\"atto.debug.metadata.v1\""));
        assert!(json.contains("\"copy_disposition\":\"copy_elided_by_compiler\""));
        assert!(json.contains("\"strategy\":\"compiler_managed_drop\""));
        assert!(json.contains("\"drop_site_line\":198"));
    }

    #[test]
    fn emits_frozen_refcount_and_guarded_arena_reclamation() {
        let program = Program {
            entry: 0,
            blocks: vec![Block {
                id: 0,
                operations: vec![
                    Op::Init {
                        owner: 1,
                        traits: Traits {
                            is_copy: false,
                            is_send: true,
                        },
                    },
                    Op::PublishFrozen {
                        owner: 1,
                        region: 7,
                        sync_proven: true,
                    },
                    Op::Init {
                        owner: 2,
                        traits: Traits {
                            is_copy: false,
                            is_send: true,
                        },
                    },
                    Op::PromoteGuarded {
                        owner: 2,
                        region: 9,
                    },
                    Op::Return,
                ],
                successors: vec![],
            }],
        };

        let ctx = EmitContext::new("cafebabe", "atto-source.cranelift", "pool.atto");
        let meta = emit_static_debug_metadata(&program, &ctx).unwrap();
        assert_eq!(
            meta.allocation_sites[0].reclamation,
            ReclamationPlan::SharedRefCountZero
        );
        assert_eq!(
            meta.allocation_sites[1].reclamation,
            ReclamationPlan::ArenaBulkFree { arena_id: 9 }
        );
    }

    #[test]
    fn fails_closed_on_invalid_cfg() {
        let bad = Program {
            entry: 0,
            blocks: vec![Block {
                id: 0,
                operations: vec![
                    Op::Init {
                        owner: 1,
                        traits: Traits {
                            is_copy: false,
                            is_send: false,
                        },
                    },
                    Op::Drop { owner: 1 },
                    Op::Read { owner: 1 },
                    Op::Return,
                ],
                successors: vec![],
            }],
        };
        let ctx = EmitContext::new("00", "atto-source.llvm", "bad.atto");
        let err = emit_static_debug_metadata(&bad, &ctx).unwrap_err();
        assert_eq!(err.code, "E_USE_AFTER_MOVE_OR_DROP");
    }
}
