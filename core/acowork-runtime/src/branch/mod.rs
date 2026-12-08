//! Context branches — the normalized context store (ADR-129).
//!
//! Design: `项目管理/p-66e68d1a/技术方案/上下文分支-归一化上下文管理-技术方案.md`.
//!
//! One sentence: the conversation log stops being the context. The context is a
//! **window over an append-only index**, and every archived stretch of
//! conversation (or every subagent job) is a **branch** whose detail lives in
//! its own file and can be recalled by id.
//!
//! ```text
//! {work_dir}/conversations/{session_id}/
//!   seg-00007.jsonl          # live trunk (rotation: see the ceiling note)
//!   index.jsonl              # one line per branch, append-only, never deleted
//!   branches/B-00007.jsonl   # raw archived messages (audit)
//!   branches/B-00007.detail.md
//!   jobs/J-00003.jsonl       # subagent context (audit)
//!   jobs/J-00003.result.md   # subagent result = the detail itself
//! ```
//!
//! ## Ceiling: the trunk is an anchor, not (yet) a rotated segment
//!
//! The current implementation keeps the whole session in the flat
//! `conversations/{sid}.jsonl` and records the trunk start as a **byte anchor**
//! (`keep_from_offset` on the projection row, read back by
//! [`layout::last_branch_anchor_offset`]). Archiving therefore *copies* the span
//! into `branches/` (that copy is what the crash-safety verify checks) and the
//! archived bytes stay in the flat log as well.
//!
//! Consequences, stated so nobody re-derives them from the design doc: the read
//! path is bounded (restore seeks to the anchor), but the file only grows, so a
//! long session's archive + restore cost is O(file) rather than O(1), and an
//! archived span costs its bytes twice.
//!
//! ponytail: upgrade path — rotate on archive: `rename` the live segment into
//! `branches/B-*.jsonl` (one atom, no copy, no verify-by-line-count), start
//! `seg-(N+1).jsonl`, and drop the anchor from the projection row's payload.
//! [`layout::active_segment`] and [`layout::segment_path`] already resolve the
//! segmented shape; nothing creates a second segment yet.
//!
//! Layering (this module is the **data model** layer — no provider calls, no
//! policy): paths, the index file, the boundary math, the projection renderer,
//! the recall cost model. The transaction that talks to a model lives in
//! [`crate::agent::archive`]; the tools live in
//! [`crate::tools::context_branch`].
//!
//! Two invariants worth restating because everything below leans on them:
//!
//! 1. **The index only grows.** No rewrite, no renumber, no delete — `at`-jumping
//!    by id (the model may guess an id) depends on monotonic ids.
//! 2. **The projection is pure derivation.** Same index in, same text out.
//!    Nothing is stored that could disagree with the index.

pub mod boundary;
pub mod layout;
pub mod projection;
pub mod recall;

pub use layout::{BranchIndexEntry, BranchKind};