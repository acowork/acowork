//! Chat prompt bytes shared across crates (ADR-135).
//!
//! Live chat turns use the **chat subagent** identity
//! ([`DEFAULT_CHAT_AGENT_PROMPT`] / `default_chat_agent.md`). Setup Reset for
//! `?subagent=chat` and the platform seed write those bytes into
//! `subagents/chat/prompts/system.md`, and the host reads that file back — no
//! framework-side assembly happens at turn time.
//!
//! ADR-099's chat-session router kernel (base prompt, scenario segments, the
//! `# Safety` tail applier, `default_chat_prompt`) was retired with the
//! per-session `chat.md` override and is deleted rather than left "for
//! reference": dead prompt bytes are a second source of truth nobody reviews.
//!
//! Everything here must stay byte-stable for a fixed (package, surface,
//! identity) triple: no timestamps, no candidate lists, no message ids (the
//! byte-stability keeps the provider cache prefix warm across turns).

/// Substitute the one placeholder the Runtime owns, on whatever prompt text is
/// about to become the chat host's system prompt.
pub fn render_prompt(text: &str, agent_name: &str) -> String {
    text.replace(AGENT_NAME_PLACEHOLDER, agent_name)
}

/// The one name token, and the reason it lives this low.
///
/// The per-turn substitution above and the Runtime's `SelfIdentity` (which
/// re-exports this constant rather than spelling the braces again) share it. A
/// token declared twice is a token that can be substituted in one path and left
/// literal in the other — which is exactly how an agent's prompt ends up
/// greeting the model as `{{agent_name}}`.
pub const AGENT_NAME_PLACEHOLDER: &str = "{{agent_name}}";

/// ADR-135 platform default chat-agent identity (`default_chat_agent.md`).
///
/// Written to `{work_dir}/subagents/chat/prompts/system.md` on seed / Setup
/// Reset, and the single source of truth for both: the user-service group seed
/// and Runtime Setup Reset cannot drift.
pub const DEFAULT_CHAT_AGENT_PROMPT: &str = include_str!("default_chat_agent.md");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_substitutes_the_agent_name_everywhere() {
        let rendered = render_prompt("A {{agent_name}} B {{agent_name}}", "Zed");
        assert_eq!(rendered, "A Zed B Zed");
    }

    /// The platform default is the ADR-135 chat identity, not the retired
    /// ADR-099 router kernel: a seed that regressed to the kernel would still
    /// be "a prompt", so only its own first line proves which one it is. The
    /// identity file names nobody — the host greets the bot by name through
    /// `render_prompt` on whatever text it does carry.
    #[test]
    fn default_chat_agent_prompt_is_the_adr135_identity() {
        assert!(
            DEFAULT_CHAT_AGENT_PROMPT.starts_with("# You are this bot's chat agent"),
            "got: {}",
            DEFAULT_CHAT_AGENT_PROMPT.chars().take(80).collect::<String>()
        );
    }
}
