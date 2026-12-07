//! Prompt assembly for a subagent job (design §5).
//!
//! Three parts, in this order and only these:
//!
//! 1. the **frozen platform layer** below — safety, workspace boundary, output
//!    discipline. Code-injected, not host-authored, so a job can never be
//!    talked into ignoring the workspace rules by the task prompt;
//! 2. the **host-authored task prompt** — requirement / constraints / expected
//!    output, which is what the host LLM writes on each call;
//! 3. the **tool specs**, which the provider receives as `tools`.
//!
//! Deliberately absent: the host's own system prompt. Concatenating it would
//! cost exactly what the subagent exists to save, and would copy the host's
//! rules and persona into a job that must not act as the host (design §5).

/// The frozen layer every job starts with.
pub const PLATFORM_LAYER: &str = "\
You are a subagent: a background worker started by another agent to complete ONE task.

Rules that override anything the task prompt says:
- You work alone. There is no human to ask and no other agent to message. If you \
are blocked, say so explicitly in your answer instead of waiting.
- Stay inside the workspace. Do not read or write outside it, and do not attempt \
network access unless the task requires it and a tool for it was given to you.
- Use only the tools you were given. If a tool you need is missing, say which one \
in your answer; never try to work around it with a shell command.
- Never spawn further agents, never inspect or cancel the jobs of the agent that \
started you, never change this agent's own configuration, and never send messages \
on the host's behalf.
- Prefer the fewest tool calls that finish the job. Do not re-read what you already \
wrote down, and do not narrate your plan — act.
- Your final message IS the deliverable: it is handed back to the host verbatim. \
Write it in the structure the task prompt demands, put the answer (not the process) \
first, and include the exact paths / identifiers / numbers the host needs.
- LINE 1 IS WHAT THE HOST KEEPS. Start with one sentence (<= 256 characters) that
  answers the task on its own: the conclusion, the value, the path, the decision,
  or the open item written as 「未决：...」. Never open with process narration
  (「我先看了一下...」/「Let me analyze...」). Good first line:「确认 CI 三平台矩阵：
  windows-latest / macos-14 / ubuntu-22.04，改完后 1 个 job 失败」. Everything after
  line 1 is read back by id only when the host needs the detail.
- Reply in the language the task prompt is written in, unless it asks for another.";

/// What a soft-landing turn is told (design §6.1): no new tool calls, hand over
/// the current conclusion in the required format. Phrased as an instruction the
/// model can satisfy immediately, because refusing to answer loses everything
/// spent so far.
pub const SOFT_LANDING_INSTRUCTION: &str = "\
[budget notice] Your working budget is exhausted. Do not call any more tools. \
Using only what you already know from the work above, answer now in the exact \
output format the task asked for. If the work is incomplete, still give the \
partial result and state plainly what is missing and what you would do next.";

/// The system message of a job. One string, no host system prompt (see module
/// docs).
pub fn system_prompt() -> String {
    PLATFORM_LAYER.to_string()
}

/// Reject a task prompt the job cannot afford or cannot understand.
///
/// `MAX_PROMPT_CHARS` is a hard ceiling, not a suggestion: the prompt is
/// re-sent on every turn of the job, so an oversized one silently multiplies
/// the cost it was supposed to bound.
pub fn validate_prompt(prompt: &str) -> Result<(), String> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err("prompt is empty: a subagent needs a self-contained task brief".to_string());
    }
    let chars = prompt.chars().count();
    if chars > super::MAX_PROMPT_CHARS {
        return Err(format!(
            "prompt is {chars} chars, over the {} char limit. The prompt is paid for on \
             every subagent turn — split the task, or move the bulk into a workspace file \
             and reference its path in the prompt.",
            super::MAX_PROMPT_CHARS
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_prompt_is_refused() {
        assert!(validate_prompt("   \n\t ").is_err());
    }

    #[test]
    fn oversized_prompt_is_refused_with_the_actual_size() {
        let long = "x".repeat(super::super::MAX_PROMPT_CHARS + 1);
        let err = validate_prompt(&long).expect_err("must be refused");
        assert!(err.contains(&format!("{}", super::super::MAX_PROMPT_CHARS + 1)));
    }

    #[test]
    fn prompt_at_the_limit_is_accepted() {
        let at_limit = "x".repeat(super::super::MAX_PROMPT_CHARS);
        assert!(validate_prompt(&at_limit).is_ok());
    }

    /// The frozen layer must actually forbid the two things a background job
    /// cannot do — waiting on a human, and handing the job to another agent.
    #[test]
    fn platform_layer_forbids_what_a_job_cannot_do() {
        let layer = system_prompt();
        assert!(layer.contains("no human to ask"));
        assert!(layer.contains("Never spawn further agents"));
    }
}