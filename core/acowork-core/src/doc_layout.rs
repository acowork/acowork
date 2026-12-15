//! The single naming convention the PM and Doc services share (design 32 §5.5).
//!
//! PM owns project / workflow identity, the Doc service owns the document
//! tree; the only thing both must agree on is *where deliverables live*. That
//! agreement is a small set of path strings, and they live here — not copied
//! into each agent's prompt — because a convention duplicated across prompts
//! is a convention that will drift the first time one of them is edited.
//!
//! The coupling is deliberately one-way: PM **renders** the path into its tool
//! responses (so every agent — including the ones we did not rewrite — reads
//! the convention out of a tool result instead of out of its instructions),
//! and Doc never learns that PM exists. Doc-side code may reference the
//! `*_DOC_ROOT` constants to recognise the tree it is serving, but must not
//! derive anything from them.
//!
//! ## Three layers of a name
//!
//! - **Identity** — `LibraryKind` on the doc side (`UserDocs` / `ProjectDocs` /
//!   `WorkflowDocs`, …). Stable across renames and locales.
//! - **Path segment** — the ASCII constants below (`Documents` / `Projects` /
//!   `Workflows`). What `path_of()` publishes and what `doc_refs` carry. Not a
//!   kebab slug (`user-docs`), not a localised label.
//! - **Display label** — frontend i18n keyed by kind. Never written back into
//!   `display_name` of a container.
//!
//! Under a project / workflow container, the **directory name is the id**,
//! not a slug of the title: it is derivable from a single value (no lookup,
//! works in any session), and a retitle does not break already-published
//! `doc_refs`. Human readability of that child is `display_name` (title) /
//! the documents inside — the directory itself is a machine handle.

/// Root-level personal-documents library (one home per account underneath).
///
/// Platform-provisioned; agents cannot `doc_mkdir` / `doc_rmdir` at the root
/// (design 20 §6.1). Display label is frontend i18n, not this string.
pub const USER_DOC_ROOT: &str = "Documents";

/// One account's favorites directory inside its personal home
/// (`Documents/u-alice/Favorites`).
///
/// A **virtual directory**: it exists on disk (so it is a normal platform
/// node with a real `dir_id`, refused for rename/move/copy/delete) but it
/// never holds document files. Its `library.json` carries the `favorites`
/// index — links (`doc_id` + the directory it lived in + `added_at`), never
/// copies. See `docs/plan/zh/doc-favorites-plan.md`.
///
/// The label rendered in the UI is frontend i18n, not this string.
pub const FAVORITES_DIR_NAME: &str = "Favorites";

/// Root directory of every project's deliverables inside the document
/// library. The vocabulary of file names under it is closed and specified in
/// design 32 §5.5; agents must not invent new names.
///
/// This is a **root-level library**, so it is created by the platform, not
/// by an agent: the doc service refuses `doc_mkdir` / `doc_rmdir` on any name
/// whose parent is the root, this one included (design 20 §6.1). Only the
/// directories below it — [`project_doc_dir`] and its children — are an
/// agent's to create.
pub const PROJECT_DOC_ROOT: &str = "Projects";

/// Root directory of every workflow's deliverables inside the document
/// library — peer of [`PROJECT_DOC_ROOT`] (design 36).
///
/// Distinct from the on-disk **attachment** namespace
/// `assets/workflows/{wid}/runs/…` (lowercase): that layout is PM's binary
/// asset tree, not a document-library path.
pub const WORKFLOW_DOC_ROOT: &str = "Workflows";

/// The doc service's **internal** route for batch doc-reference validation
/// (`POST /refs/validate`) — the endpoint `pm_submit_task` calls to learn
/// whether a submitted `doc_refs` entry resolves (design 32 §3, plan §7 G4).
///
/// It lives here, in the crate both the Doc service and PM already depend
/// on, because it is a **wire contract between two services**: the Doc
/// service registers the route with this constant, PM builds its URL from
/// this constant, and the Gateway's doc proxy strips only its own `/api/doc`
/// public prefix. A second copy of the string is a bug waiting to happen —
/// and it *was* one: PM shipped `/api/doc/api/refs/validate` (the Doc
/// service's route with an extra `/api` glued on) while the Doc service
/// registered `/refs/validate`, so every `pm_submit_task` carrying
/// `doc_refs` failed with a 404 that no unit test caught, because the PM
/// test stub mocked the same wrong path the implementation used.
///
/// Note the shape: **no `/api` prefix**. The doc router mounts its REST
/// routes without one (`core/acowork-doc/src/api/router.rs`), and the
/// Gateway's doc proxy forwards `/api/doc/{rest}` → `{doc}/{rest}`.
///
/// The public (Gateway-facing) form is [`DOC_REFS_VALIDATE_GATEWAY_PATH`].
pub const DOC_REFS_VALIDATE_ROUTE: &str = "/refs/validate";

/// The same endpoint as seen through the Gateway's doc reverse proxy:
/// `POST /api/doc/refs/validate` — what PM actually calls.
///
/// The Gateway mounts the doc proxy at `/api/doc/{*rest}` and forwards
/// `{rest}` to the doc process unchanged, so the public path is the doc
/// route with the Gateway's own `/api/doc` prefix in front of it.
pub const DOC_REFS_VALIDATE_GATEWAY_PATH: &str = "/api/doc/refs/validate";

/// The doc service's route for **converging one project's document
/// directory** (`POST /project-docs/projects`) — the endpoint PM pushes after
/// a project is created, retitled (roster unchanged) or changes membership,
/// and the one its startup backfill replays for projects that predate this
/// feature.
///
/// Same shape rule as [`DOC_REFS_VALIDATE_ROUTE`]: **no `/api` prefix** (the
/// doc router mounts bare, the Gateway strips only its own prefix), and the
/// string lives here rather than in either service so the two cannot drift.
/// The public form is [`DOC_PROJECT_DOCS_GATEWAY_PATH`].
pub const DOC_PROJECT_DOCS_ROUTE: &str = "/project-docs/projects";

/// The same endpoint as seen through the Gateway's doc reverse proxy:
/// `POST /api/doc/project-docs/projects` — what PM actually calls.
pub const DOC_PROJECT_DOCS_GATEWAY_PATH: &str = "/api/doc/project-docs/projects";

/// The doc service's route for **converging one workflow's document
/// directory** (`POST /workflow-docs/workflows`) — peer of
/// [`DOC_PROJECT_DOCS_ROUTE`].
pub const DOC_WORKFLOW_DOCS_ROUTE: &str = "/workflow-docs/workflows";

/// Gateway-facing form: `POST /api/doc/workflow-docs/workflows`.
pub const DOC_WORKFLOW_DOCS_GATEWAY_PATH: &str = "/api/doc/workflow-docs/workflows";

/// `POST /refs/resolve` — 地址解析（不是校验）：一条 ref → 它指向的条目描述
/// （`doc_id` / 人读 path / `name` / `ext`），或者 `denied` / `not_found` / `invalid`。
///
/// 与 [`DOC_REFS_VALIDATE_ROUTE`] 共用**同一份**解析实现（`resolve_entry`），差别只在
/// 策略：`validate` 是 PM 的 `doc_refs` 提交闸门，额外要求条目是 Markdown 文档；
/// `resolve` 是链接/打开侧的寻址，认文档库里的**每一种**条目（pdf / docx / pptx …）。
///
/// 分成两条路由而不是一条加参数，是因为「策略」属于各自的消费方：把 PM 的
/// markdown 闸门变成全局约束，正是这次收敛要修的那类错位（技术方案 P0）。
///
/// 与 validate 一样**没有 `/api` 前缀**：doc 路由裸挂，Gateway 只剥自己的
/// `/api/doc`。公开形态见 [`DOC_REFS_RESOLVE_GATEWAY_PATH`]。
pub const DOC_REFS_RESOLVE_ROUTE: &str = "/refs/resolve";

/// The same endpoint as seen through the Gateway's doc reverse proxy:
/// `POST /api/doc/refs/resolve`.
pub const DOC_REFS_RESOLVE_GATEWAY_PATH: &str = "/api/doc/refs/resolve";

/// The document directory of one project, as a Doc path
/// (`Projects/p-1a2b3c`-style, **without** a trailing slash so it can be
/// joined with `/`).
///
/// Callers pass the value straight through to `doc_mkdir` /
/// `doc_write(reference = format!("{dir}/PRD.md"))`; it is never a filesystem
/// path.
pub fn project_doc_dir(project_id: &str) -> String {
    format!("{PROJECT_DOC_ROOT}/{project_id}")
}

/// The document directory of one workflow, as a Doc path
/// (`Workflows/w-d3e1a502`-style, **without** a trailing slash).
///
/// Same join rule as [`project_doc_dir`]. Not the on-disk attachment root
/// under `assets/workflows/…`.
pub fn workflow_doc_dir(workflow_id: &str) -> String {
    format!("{WORKFLOW_DOC_ROOT}/{workflow_id}")
}

/// The five participant deliverable areas under [`project_doc_dir`] — the
/// controlled revision of design 32 §5.5's closed vocabulary (plan
/// `pm-doc-agent-participation-plan` §6, decision D-2).
///
/// A participant writes files into exactly one of these areas and never
/// invents a sixth. The areas are created by the PM's `project-setup`
/// (one pass, root first); a participant that finds an area missing reports
/// the gap through `pm_add_activity` instead of creating it — the project
/// tree has exactly one governor.
///
/// These are the *documented* vocabulary, not yet a consumed one: the PM
/// bootstrap that creates the directories is agent-side prose in the
/// `project-setup` skill, so today the only Rust readers are the tests in
/// this module. The constants exist so that "a participant artifact has a
/// place in the tree" is a compiled fact rather than a sentence — the first
/// Rust consumer (a bootstrap pass, or a Doc-side assertion) reads these
/// instead of re-typing the names.
pub const DOC_AREA_TECH_DESIGN: &str = "技术方案";
pub const DOC_AREA_REVIEW: &str = "评审";
pub const DOC_AREA_TESTING: &str = "测试";
pub const DOC_AREA_ACCEPTANCE: &str = "验收";
pub const DOC_AREA_RESEARCH: &str = "调研";

/// All five areas, in tree order — the enumeration the vocabulary tests walk
/// (and any future Rust-side bootstrap).
pub const DOC_AREAS: [&str; 5] = [
    DOC_AREA_TECH_DESIGN,
    DOC_AREA_REVIEW,
    DOC_AREA_TESTING,
    DOC_AREA_ACCEPTANCE,
    DOC_AREA_RESEARCH,
];

/// The document directory of one area of one project, as a Doc path
/// (`Projects/p-1a2b3c/技术方案`-style, **without** a trailing slash, same
/// join rule as [`project_doc_dir`]).
///
/// `area` is a single tree segment. The five participant areas are the
/// constants above; PM's own subdirectories (`周报`, `会议纪要`) are equally
/// valid inputs — this function composes any segment under the project
/// directory and does not validate the vocabulary, which is why the closed
/// set lives here as constants rather than as a runtime check.
pub fn project_doc_area(project_id: &str, area: &str) -> String {
    format!("{}/{}", project_doc_dir(project_id), area)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_dir_is_derived_from_the_id_alone() {
        assert_eq!(project_doc_dir("p-1a2b"), "Projects/p-1a2b");
        // No trailing slash: callers join with `/` themselves.
        assert!(!project_doc_dir("p-1a2b").ends_with('/'));
    }

    #[test]
    fn workflow_dir_is_derived_from_the_id_alone() {
        assert_eq!(workflow_doc_dir("w-d3e1a502"), "Workflows/w-d3e1a502");
        assert!(!workflow_doc_dir("w-d3e1a502").ends_with('/'));
    }

    #[test]
    fn roots_are_single_ascii_segments() {
        for root in [USER_DOC_ROOT, PROJECT_DOC_ROOT, WORKFLOW_DOC_ROOT] {
            assert!(!root.contains('/'));
            assert!(root.is_ascii());
        }
    }

    /// **Design 32 §5.5 controlled revision (plan §6):** the five
    /// participant areas compose with the project directory into
    /// `Projects/{project_id}/{area}` — the shape the PM `project-setup`
    /// bootstrap builds and the participant `project-participation` skill
    /// writes into. The composition must go through [`project_doc_dir`]
    /// (one join rule), and every area must stay a single tree segment.
    #[test]
    fn participant_areas_compose_under_the_project_directory() {
        for area in DOC_AREAS {
            assert!(
                !area.contains('/'),
                "area `{area}` is not a single tree segment"
            );
            assert_eq!(
                project_doc_area("p-1a2b", area),
                format!("{}/p-1a2b/{}", PROJECT_DOC_ROOT, area)
            );
            // The area directory never invents its own join rule.
            assert_eq!(
                project_doc_area("p-1a2b", area),
                format!("{}/{}", project_doc_dir("p-1a2b"), area)
            );
        }
        assert_eq!(
            project_doc_area("p-1a2b", DOC_AREA_TECH_DESIGN),
            "Projects/p-1a2b/技术方案"
        );
    }

    #[test]
    fn the_area_vocabulary_is_closed_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for area in DOC_AREAS {
            assert!(seen.insert(area), "area `{area}` is declared twice");
        }
        assert_eq!(DOC_AREAS.len(), 5);
    }

    /// The doc route carries **no** `/api` prefix: the doc router mounts
    /// its REST routes bare, and the Gateway's doc proxy strips only its
    /// own `/api/doc` public prefix. A stray `/api` here is exactly the
    /// 404 bug (PM called `/api/doc/api/refs/validate`).
    #[test]
    fn the_refs_validate_route_carries_no_api_prefix() {
        assert_eq!(DOC_REFS_VALIDATE_ROUTE, "/refs/validate");
        assert!(
            !DOC_REFS_VALIDATE_ROUTE.starts_with("/api"),
            "the doc router mounts REST routes without an `/api` prefix: {}",
            DOC_REFS_VALIDATE_ROUTE
        );
    }

    /// `/refs/resolve` is the addressing endpoint; `/refs/validate` is PM's
    /// submission gate on top of it. Two routes, one resolver — the strings must
    /// stay distinct, otherwise the two policies collapse into one.
    #[test]
    fn refs_resolve_is_a_separate_route_from_refs_validate() {
        assert_eq!(DOC_REFS_RESOLVE_ROUTE, "/refs/resolve");
        assert_ne!(DOC_REFS_RESOLVE_ROUTE, DOC_REFS_VALIDATE_ROUTE);
        assert!(
            !DOC_REFS_RESOLVE_ROUTE.starts_with("/api"),
            "the doc router mounts REST routes without an `/api` prefix: {}",
            DOC_REFS_RESOLVE_ROUTE
        );
        assert_eq!(
            DOC_REFS_RESOLVE_GATEWAY_PATH,
            format!("/api/doc{DOC_REFS_RESOLVE_ROUTE}"),
            "the Gateway strips exactly `/api/doc`; the rest reaches the doc service verbatim"
        );
    }

    /// The Gateway-facing path is the doc route behind the Gateway's own
    /// `/api/doc` prefix — and **only** that prefix.
    #[test]
    fn the_gateway_path_is_the_doc_route_behind_the_gateway_prefix() {
        assert_eq!(DOC_REFS_VALIDATE_GATEWAY_PATH, "/api/doc/refs/validate");
        assert_eq!(
            DOC_REFS_VALIDATE_GATEWAY_PATH,
            format!("/api/doc{DOC_REFS_VALIDATE_ROUTE}"),
            "the Gateway strips exactly `/api/doc`; the rest reaches the doc service verbatim"
        );
        assert_eq!(
            DOC_PROJECT_DOCS_GATEWAY_PATH,
            format!("/api/doc{DOC_PROJECT_DOCS_ROUTE}"),
            "same inversion rule for the project-docs route PM pushes"
        );
        assert_eq!(
            DOC_WORKFLOW_DOCS_GATEWAY_PATH,
            format!("/api/doc{DOC_WORKFLOW_DOCS_ROUTE}"),
            "same inversion rule for the workflow-docs route PM pushes"
        );
    }
}
