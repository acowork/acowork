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
//! {work_dir}/conversations/
//!   {session_id}.jsonl              # the trunk: append-only, prefix-dropped on archive
//!   {session_id}/index.jsonl        # one line per branch, append-only
//!   {session_id}/branches/B-00007.json        # {goal, conclusion, evidence[]}
//!   {session_id}/branches/B-00007.detail.md   # its render (never read back)
//!   {session_id}/branches/B-00007.jsonl       # audit copy of the span
//!   {session_id}/jobs/J-00003.result.json     # a subagent, same schema
//!   {session_id}/jobs/J-00003.result.md
//!   {session_id}/jobs/J-00003.jsonl
//! ```
//!
//! ## The trunk is an anchor, not a rotated segment
//!
//! The session log **is** split: archiving moves the span out of
//! `conversations/{sid}.jsonl` and leaves only the surviving trunk behind, so
//! the branch files are the one copy of the archived stretch rather than a
//! duplicate of it. The log and the index stay two strictly-append-ordered
//! halves of one timeline — every archive happened before everything still in
//! the log — which is what lets the read side concatenate them with no boundary
//! inference at all.
//!
//! ADR-106 D4/D5 round projection stores `RoundRecord.user/answer` as positions
//! inside `conversations/{sid}.jsonl`, so truncation invalidates those
//! positions. [`crate::conversation::ConversationWriter::truncate_front`] owns
//! that consequence: it rebuilds the log index and deletes the
//! `{sid}.jsonl.rounds` side table, which the next read rebuilds from the rows
//! that survived. Truncation is the last step of the transaction for that
//! reason.
//!
//! Ceiling, stated so nobody re-derives it: the read side learns the archived
//! prefix by reading `{sid}/index.jsonl` in full (it is per-session, loaded
//! once when the session opens and appended to on commit). A session with tens
//! of thousands of archives would pay that on every open; the upgrade path is a
//! byte offset in a footer, not a second index.
//!
//! //! Layering (this module is the **data model** layer — no provider calls, no
//! policy): the schema and its validator ([`contract`]), paths and the index
//! file ([`layout`]), the projection renderer ([`projection`]), the recall cost
//! model ([`recall`]). The transaction that commits a branch lives in
//! [`crate::agent::archive`]; the tools live in
//! [`crate::tools::context_branch`]. Nothing in here calls a model — archiving
//! has no model call at all, by design (ADR-129 §5).
//!
//! Two invariants worth restating because everything below leans on them:
//!
//! 1. **The index only grows.** No rewrite, no renumber, no delete — `at`-jumping
//!    by id (the model may guess an id) depends on monotonic ids.
//! 2. **The projection is pure derivation.** Same index in, same text out.
//!    Nothing is stored that could disagree with the index.

pub mod contract;
pub mod layout;
pub mod projection;
pub mod recall;
pub mod store;

pub use layout::{BranchIndexEntry, BranchKind};