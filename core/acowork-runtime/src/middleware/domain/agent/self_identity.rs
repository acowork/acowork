//! The agent's **own** identity — one fact, one renderer, two assemblies.
//!
//! # The fact
//!
//! An instance has exactly one name, `agent_config.json` → `name`, materialized
//! once at bootstrap and exposed as [`AgentCore::instance_name`]. It is the
//! string the human sees in the sidebar and the string the agent must call
//! itself — a second name anywhere is the drift this module exists to stop
//! (an agent calling itself "SSE" while the people it talks to say "SSE.Kevin").
//!
//! # The defect this module fixes
//!
//! Prompt assembly has two independent paths, and neither *guaranteed* the
//! name reached the model:
//!
//! - the execution session's base is `prompts/*.md` concatenated
//!   ([`crate::middleware::domain::package::prompt_builder`]) — package content only, no
//!   interpolation at all, and a shipped `system.md` states a role, never a
//!   name. Measured: an agent asked its name answered "I have no display
//!   nickname" while it did, in fact, have one;
//! - the chat layer did substitute `{{agent_name}}`
//!   ([`crate::middleware::domain::agent::chat_router::prompt::build_block_a`]), but only inside
//!   text that *contains* the placeholder — a `chat.md` seeded before the
//!   placeholder existed, or any hand-written override without it, silently
//!   dropped the name with no failure signal.
//!
//! With nothing said about itself, the model falls back to its own model card:
//! "I am <model name>, made by <vendor>". That answer is not a hallucination,
//! it is the only self-information the request contained.
//!
//! # The shape
//!
//! [`SelfIdentity`] is the data model, [`SelfIdentity::render_section`] is the
//! one renderer of the framework-owned `## Self` section, and
//! [`SelfIdentity::substitute`] is the one interpolation rule for package text.
//! Both assemblies take the section from here and place it **first**: identity
//! is what the model should read before the role prose that assumes it, and the
//! section is the most byte-stable part of the prompt, so being first costs no
//! cache — a rename costs exactly one miss on both surfaces, and a rename is
//! rare (see `self_evolve`).
//!
//! The section is framework data, like the chat layer's non-trimmable safety
//! tail: package prose may add to it, never delete it. That is why it is
//! rendered from [`SelfIdentity`] and not from a `{{agent_name}}` in a file the
//! package author controls.

use crate::middleware::domain::agent::agent_core::AgentCore;
use acowork_core::chat_prompt::render_prompt;

/// Placeholder a package file may carry; substituted from the live name.
///
/// Re-exported from [`acowork_core::chat_prompt`], which owns the token: the
/// kernel, the persona sentence and the framework-default table all resolve the
/// same string, and a second literal here is how one path substitutes while
/// another leaves it un-substituted.
pub use acowork_core::chat_prompt::AGENT_NAME_PLACEHOLDER;

/// Neutral stand-in for a missing name, so a structural section never reads
/// "Your name: " with nothing after it.
const FALLBACK_NAME: &str = "this agent";

/// Heading of the section. Stable bytes: it is part of every cached prefix.
pub const SELF_SECTION_HEADING: &str = "## Self";

/// The agent's self-description, as every prompt path sees it.
///
/// Owned rather than borrowed because it crosses into
/// [`crate::middleware::domain::agent::context::ContextBuilder`] as rendered text, and because it
/// is rebuilt from one `AgentCore` read per turn — cheap, and it means a rename
/// takes effect on the next turn instead of at the next restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfIdentity {
    /// The instance's one name (`agent_config.json` `name`). There is
    /// deliberately no `display_name` slot — see the module docs.
    name: String,
    /// Package role (`manifest.role`), when the manifest declares one.
    role: Option<String>,
    /// Package description (`manifest.description`). Used by the persona
    /// sentence, **not** by the `## Self` section: the role prose in
    /// `system.md` already carries the detail, and repeating a ~300-byte
    /// description in every request of both surfaces is a standing cost for
    /// no new information.
    description: String,
}

impl SelfIdentity {
    /// Build from parts. Blank fields degrade rather than fail — a manifest is
    /// allowed to omit `role` and `description`.
    pub fn new(
        name: impl Into<String>,
        role: Option<impl Into<String>>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            role: role
                .map(Into::into)
                .filter(|r: &String| !r.trim().is_empty()),
            description: description.into(),
        }
    }

    /// The live identity of this instance, read from the shared core.
    ///
    /// Reads `instance_name` at call time, so a rename already applied through
    /// `usecases::instance_identity::apply_name` (the one writer, ADR-111) is
    /// visible on the next turn of every surface.
    pub fn from_core(core: &AgentCore) -> Self {
        Self::new(
            core.instance_name(),
            core.manifest.role.clone(),
            core.manifest.description.clone(),
        )
    }

    /// The identity a *package* may carry: the name is left as a placeholder
    /// for per-turn substitution, because a package is one file for every
    /// install while a name belongs to one instance.
    pub fn placeholder(role: Option<impl Into<String>>, description: impl Into<String>) -> Self {
        Self::new(AGENT_NAME_PLACEHOLDER, role, description)
    }

    /// The name as it must be spoken: trimmed, or the neutral fallback.
    pub fn name(&self) -> &str {
        let trimmed = self.name.trim();
        if trimmed.is_empty() {
            FALLBACK_NAME
        } else {
            trimmed
        }
    }

    /// The declared role, if any.
    pub fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }

    /// The declared description (may be empty).
    pub fn description(&self) -> &str {
        self.description.trim()
    }

    /// The framework-owned `## Self` section.
    ///
    /// Fixed shape, and deliberately **non-duplicating**: the one rule that
    /// turns a self-question into a correct answer, plus the name — but the name
    /// only when the surrounding prompt does not already state it
    /// (`include_name`). A package `system.md` never names the agent, so the
    /// execution path gets both lines; a `chat.md` (or the seeded default) opens
    /// with the kernel's `"{{agent_name}}"` and a `## Persona` that already says
    /// "You are X, Role", so that surface would otherwise carry the same
    /// identity three times in two competing structures.
    ///
    /// The role and description are never restated here: they are the persona's
    /// (§ `## Persona`) or the package prose's job, and a second copy is what
    /// makes a prompt read as two overlapping documents.
    ///
    /// No turn state, no timestamps, no environment — the bytes change on a
    /// rename and never otherwise.
    pub fn render_section(&self, include_name: bool) -> String {
        let mut out = String::with_capacity(512);
        out.push_str(SELF_SECTION_HEADING);
        out.push('\n');
        if include_name {
            out.push_str(&format!("- Your name: {}\n", self.name()));
        }
        out.push_str(
            "You are this agent, not the model behind it. Answer a question about your name, \
             who you are or what you are called from this prompt. Which LLM you run on is a \
             different, factual question: answer that one separately, and never let it replace \
             who you are.\n",
        );
        out
    }

    /// True when `text` already names this agent, i.e. a `## Self` name line
    /// would be a second statement of the same fact.
    ///
    /// A false positive (a name that happens to appear as an ordinary word) only
    /// drops a redundant line — the rule survives — so this stays a plain
    /// containment test rather than word-boundary logic.
    pub fn is_named_in(&self, text: &str) -> bool {
        text.contains(self.name())
    }

    /// Substitute [`AGENT_NAME_PLACEHOLDER`] in package text.
    ///
    /// Applied to prompt bodies, never to the `## Self` section (which holds the
    /// literal name already) — so the two can never disagree.
    pub fn substitute(&self, text: &str) -> String {
        render_prompt(text, self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ida() -> SelfIdentity {
        SelfIdentity::new(
            "  FE.Rel  ",
            Some("Frontend Application Engineer"),
            "Builds UI and proves it in a browser.",
        )
    }

    #[test]
    fn section_states_the_name_once_and_never_restates_the_role() {
        let section = ida().render_section(true);
        assert!(section.starts_with(SELF_SECTION_HEADING));
        assert!(
            section.contains("- Your name: FE.Rel\n"),
            "trimmed name: {section}"
        );
        // Role and description belong to the persona / package prose; a second
        // copy here is what made the prompt read as two overlapping documents.
        assert!(!section.contains("- Your role:"));
        assert!(!section.contains("Frontend Application Engineer"));
        assert!(!section.contains("proves it in a browser"));
    }

    #[test]
    fn the_name_line_is_dropped_when_the_surrounding_prompt_already_names_the_agent() {
        // The chat surface's kernel and `## Persona` both name the agent, so a
        // name line here would be a third statement of the same fact.
        let identity = ida();
        assert!(identity.is_named_in("You are FE.Rel, Frontend Application Engineer."));
        let rule_only = identity.render_section(false);
        assert!(rule_only.starts_with(SELF_SECTION_HEADING));
        assert!(!rule_only.contains("Your name:"));
        // The rule that turns a self-question into a correct answer survives
        // either way — that is the half the model actually needs.
        assert!(rule_only.contains("not the model behind it"));
        assert!(identity.render_section(true).contains("not the model behind it"));
        // A prompt that does not name the agent (a package `system.md`) gets the
        // name line.
        assert!(!identity.is_named_in("You are a frontend application engineer."));
    }

    #[test]
    fn section_carries_no_description_and_no_turn_state() {
        let first = ida().render_section(true);
        let second = ida().render_section(true);
        assert_eq!(first, second, "byte-stable across renders");
        assert!(!first.contains("proves it in a browser"));
        assert!(!first.contains("20"), "no timestamp leaked: {first}");
    }

    #[test]
    fn a_blank_name_degrades_to_a_neutral_placeholder() {
        let section = SelfIdentity::new("   ", None::<String>, "").render_section(true);
        assert!(section.contains(&format!("- Your name: {FALLBACK_NAME}\n")));
    }

    #[test]
    fn substitute_replaces_the_one_placeholder_the_runtime_owns() {
        let identity = ida();
        assert_eq!(
            identity.substitute("You are {{agent_name}}, twice {{agent_name}}."),
            "You are FE.Rel, twice FE.Rel."
        );
        // Package text without the placeholder passes through unchanged.
        assert_eq!(identity.substitute("No name here."), "No name here.");
    }

    #[test]
    fn placeholder_identity_keeps_the_token_for_per_turn_substitution() {
        let seeded = SelfIdentity::placeholder(Some("Architect"), "Reviews decisions.");
        assert_eq!(seeded.name(), AGENT_NAME_PLACEHOLDER);
        assert!(seeded
            .render_section(true)
            .contains(&format!("- Your name: {AGENT_NAME_PLACEHOLDER}")));
    }

    #[test]
    fn identity_from_core_reads_the_instance_name_not_the_package_name() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-self-identity-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = crate::model::config::RuntimeConfig {
            work_dir: dir.to_string_lossy().to_string(),
            ..crate::model::config::RuntimeConfig::default()
        };
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.identity"
            version = "1.0.0"
            name = "FE"
            role = "Frontend Application Engineer"
            description = "Builds UI."
            author = "test"
            runtime_version = "0.1.0"

            [llm]
            provider = "ark"
            model = "doubao-pro"
            "#,
        )
        .unwrap();
        let core = AgentCore::new(
            config,
            manifest,
            std::sync::Arc::new(acowork_core::providers::mock::MockProvider::single_text("ok")),
            vec![],
        );

        // Un-materialized: the package name stands in, so the prompt is never
        // nameless — but it is not the instance's name yet either.
        assert_eq!(SelfIdentity::from_core(&core).name(), "FE");

        core.set_instance_name("FE.Rel");
        assert_eq!(SelfIdentity::from_core(&core).name(), "FE.Rel");

        // The live read is what makes a rename reach the next turn.
        core.set_instance_name("FE.Next");
        assert_eq!(SelfIdentity::from_core(&core).name(), "FE.Next");

        std::fs::remove_dir_all(&dir).ok();
    }
}