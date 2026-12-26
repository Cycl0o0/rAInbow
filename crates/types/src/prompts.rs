use super::*;

pub fn role_for(mode: RelayMode, idx: usize) -> (&'static str, &'static str) {
    match mode {
        RelayMode::Pair => (
            "peer",
            "Build on the previous work. Reject it if it is wrong or untested.",
        ),
        RelayMode::Force => (
            "adversary",
            "Find defects and fix them. Sign off only when the work is correct and tested.",
        ),
        RelayMode::Review if idx == 0 => {
            ("builder", "Implement the goal. Address every review point.")
        }
        RelayMode::Review => (
            "reviewer",
            "Run the work. Demand concrete fixes. Do not sign off early.",
        ),
    }
}
fn truncate(s: &str) -> String {
    if s.len() <= PROMPT_CLAMP {
        return s.to_owned();
    }
    let mut end = PROMPT_CLAMP;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…[truncated]", &s[..end])
}
pub fn frame_relay(
    slot: &AgentSlot,
    prev_name: &str,
    prev_text: &str,
    goal: &str,
    team: &str,
    mode: RelayMode,
    idx: usize,
    seed: bool,
) -> String {
    let prev = truncate(prev_text);
    if slot.has_run {
        return format!(
            "Your turn, {}. Inspect {}'s files. Advance the goal. Challenge weak work. End with <<RAINBOW_DONE>> only if the goal is met.\n\n{} said:\n\"\"\"\n{}\n\"\"\"",
            slot.name, prev_name, prev_name, prev
        );
    }
    let (role, directive) = role_for(mode, idx);
    let mut prompt = format!(
        "You are {}. Shared working directory. Team order: {}. Role: {}.\n\nGoal:\n{}\n\nDo one concrete step toward the goal. Inspect files on disk. Reply with: files changed, commands and results, next step, disagreements.\n{}\nThe last line may be exactly <<RAINBOW_DONE>> only when the goal is met. Never write that token anywhere else.",
        slot.name, team, role, goal, directive
    );
    if seed {
        prompt.push_str("\nStart. Take the first step, then hand off.");
    } else {
        prompt.push_str(&format!(
            "\nPrevious engineer {} said:\n\"\"\"\n{}\n\"\"\"",
            prev_name, prev
        ));
    }
    prompt
}
pub fn frame_ask(slot: &AgentSlot, prompt: &str) -> String {
    if slot.has_run {
        prompt.to_owned()
    } else {
        format!(
            "You share this working directory. Read or edit files as needed, then answer directly.\n\n{prompt}"
        )
    }
}
