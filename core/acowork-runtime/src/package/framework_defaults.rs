//! Prompt files the **framework** owns a default for — the data model behind
//! seeding and resetting them.
//!
//! # Why this is a table and not an `if`
//!
//! A package authors `system.md` / `rules.md` / `summary.md`; the framework
//! authors a default for a different set of files ([`FRAMEWORK_DEFAULT_PROMPTS`]).
//! Those two sets answer different questions and must not be confused:
//!
//! - a **package** file's original bytes exist only inside the `.bot` archive.
//!   Installation extracts the archive and keeps no copy
//!   (`acowork-node`'s `install_package`), so once the operator edits
//!   `rules.md` the Runtime has nothing to restore it from. Such a file cannot
//!   be reset here, and offering a reset that silently does nothing would be
//!   worse than not offering it;
//! - a **framework** file's default is code. `prompts/chat.md` holds the whole
//!   chat-layer prompt, whose built-in lives in
//!   [`acowork_core::chat_prompt`] and changes with every Runtime upgrade — so it
//!   is the one file the operator can both lose and get back.
//!
//! Three operations read this table and nothing else: seeding on install
//! ([`crate::package::prompt_builder::seed_chat_prompt`]), the Debug panel's
//! reset (`POST /agents/{id}/prompts/reset`) and the "is this still the
//! built-in?" question. One table means a new framework-owned prompt is added in
//! one place, and the three cannot disagree about which files those are.
//!
//! # Shape of the bytes
//!
//! The name is written as `{{agent_name}}`, never literally: the file is package
//! content shared by every install (and replaced on upgrade), while a name
//! belongs to one instance and changes when the human renames it. Substitution
//! happens per turn in
//! [`crate::agent::chat_router::prompt::build_block_a`], which is also the only
//! writer of [`crate::agent::self_identity::AGENT_NAME_PLACEHOLDER`].

use std::path::{Path, PathBuf};

use crate::agent::self_identity::SelfIdentity;

/// One prompt file whose default the framework ships.
#[derive(Debug, Clone, Copy)]
pub struct FrameworkDefault {
    /// File name inside the package's `prompts/` directory.
    pub filename: &'static str,
    /// What the file is, for logs and for the panel's "what will be reset" text.
    pub description: &'static str,
    /// Render the default bytes. Takes the *placeholder* identity — the renderer
    /// is the per-turn substitution, not this function.
    pub render: fn(&SelfIdentity) -> String,
}

/// Every prompt file the framework can re-create. Today exactly one.
///
/// `chat.md` is here because ADR-099 made it the whole chat-layer prompt rather
/// than a persona fragment: it is wide (up to
/// [`acowork_core::chat_prompt::MAX_CHAT_PROMPT_BYTES`]), it is edited in place
/// by the operator, and its built-in moves with Runtime releases — the three
/// properties that make "put it back" a real operation.
pub const FRAMEWORK_DEFAULT_PROMPTS: &[FrameworkDefault] = &[FrameworkDefault {
    filename: "chat.md",
    description: "the whole chat-layer prompt (kernel, persona, scenario, safety tail)",
    render: |identity| {
        acowork_core::chat_prompt::default_chat_prompt(
            false,
            &crate::agent::chat_router::prompt::default_persona(identity),
        )
    },
}];

/// The entry for `filename`, or `None` when the framework ships no default for
/// it (a package-authored file, or a name that is not a prompt at all).
pub fn framework_default(filename: &str) -> Option<&'static FrameworkDefault> {
    FRAMEWORK_DEFAULT_PROMPTS
        .iter()
        .find(|entry| entry.filename == filename)
}

/// True when `filename` is a file this module can re-create.
pub fn has_framework_default(filename: &str) -> bool {
    framework_default(filename).is_some()
}

/// Where a framework default lands inside a package directory.
pub fn path_in(package_dir: &Path, filename: &str) -> PathBuf {
    package_dir.join("prompts").join(filename)
}

/// Why a write failed — kept apart from `io::Error` so the HTTP layer can tell
/// "this file has no framework default" (a caller error, 422) from "the disk
/// refused" (a server problem, 500).
#[derive(Debug)]
pub enum WriteDefaultError {
    /// The name is not in [`FRAMEWORK_DEFAULT_PROMPTS`].
    NoDefault { filename: String },
    /// Creating `prompts/`, or writing the file, failed.
    Io { path: PathBuf, source: std::io::Error },
}

impl std::fmt::Display for WriteDefaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDefault { filename } => write!(
                f,
                "`{filename}` has no framework default: it is package content, and \
                 installation keeps no copy of the original"
            ),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

/// Write the framework default for `filename` into `package_dir/prompts/`,
/// **overwriting** whatever is there. The one writer shared by seeding (which
/// calls it only when the file is absent) and reset (which means overwrite).
///
/// `identity` must be a placeholder identity — see the module docs. Creating
/// `prompts/` is included because a package may legitimately ship none, and a
/// reset into a missing directory is still a valid request.
pub fn write_default(
    package_dir: &Path,
    filename: &str,
    identity: &SelfIdentity,
) -> Result<usize, WriteDefaultError> {
    let Some(entry) = framework_default(filename) else {
        return Err(WriteDefaultError::NoDefault {
            filename: filename.to_string(),
        });
    };
    let text = (entry.render)(identity);
    let path = path_in(package_dir, filename);
    if let Some(parent) = path.parent()
        && let Err(source) = std::fs::create_dir_all(parent)
    {
        return Err(WriteDefaultError::Io { path: parent.into(), source });
    }
    std::fs::write(&path, &text).map_err(|source| WriteDefaultError::Io { path, source })?;
    Ok(text.len())
}

/// True when `current` is still exactly the framework default for `filename` —
/// i.e. the operator has not edited it. Used to decide whether a Runtime upgrade
/// may speak of the file as "the built-in prompt" without lying.
pub fn is_framework_default(filename: &str, current: &str, identity: &SelfIdentity) -> bool {
    match framework_default(filename) {
        Some(entry) => (entry.render)(identity) == current,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholder() -> SelfIdentity {
        SelfIdentity::placeholder(Some("Frontend Application Engineer"), "Builds UI.")
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "acowork-test-fwdefault-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn every_entry_renders_a_placeholder_name_and_the_safety_tail() {
        for entry in FRAMEWORK_DEFAULT_PROMPTS {
            let text = (entry.render)(&placeholder());
            assert!(
                text.contains(crate::agent::self_identity::AGENT_NAME_PLACEHOLDER),
                "`{}` must keep the name a placeholder: the file is package content",
                entry.filename
            );
            assert!(
                text.ends_with(acowork_core::chat_prompt::CHAT_PROMPT_TAIL),
                "`{}` must carry the non-trimmable tail",
                entry.filename
            );
            assert!(!entry.description.is_empty());
        }
    }

    #[test]
    fn a_name_with_no_framework_default_is_refused_rather_than_written() {
        let dir = temp_dir("nodflt");
        let err = write_default(&dir, "rules.md", &placeholder())
            .expect_err("rules.md is package content");
        assert!(matches!(err, WriteDefaultError::NoDefault { .. }));
        assert!(!path_in(&dir, "rules.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_default_overwrites_and_creates_the_prompts_directory() {
        let dir = temp_dir("write");
        // No `prompts/` at all — a package that ships none is still resettable.
        let written = write_default(&dir, "chat.md", &placeholder()).expect("write");
        let path = path_in(&dir, "chat.md");
        let text = std::fs::read_to_string(&path).expect("read back");
        assert_eq!(written, text.len());
        assert_eq!(text, (framework_default("chat.md").unwrap().render)(&placeholder()));

        std::fs::write(&path, "mine").expect("edit");
        assert!(!is_framework_default(
            "chat.md",
            &std::fs::read_to_string(&path).unwrap(),
            &placeholder()
        ));

        // Reset means overwrite: the edit is gone.
        let _ = write_default(&dir, "chat.md", &placeholder()).expect("reset");
        assert!(is_framework_default(
            "chat.md",
            &std::fs::read_to_string(&path).unwrap(),
            &placeholder()
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_table_and_the_overridable_list_agree_on_which_files_exist() {
        // A framework default that is not an overridable prompt would never be
        // read, and an overridable prompt with a default the table does not know
        // could never be reset. Both are silent failures, so pin the containment.
        for entry in FRAMEWORK_DEFAULT_PROMPTS {
            assert!(
                crate::package::prompt_builder::is_overridable_prompt(entry.filename),
                "`{}` has a framework default but is not an overridable prompt",
                entry.filename
            );
        }
    }
}