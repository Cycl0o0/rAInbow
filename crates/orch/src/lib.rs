//! Synchronous relay and bounded DAG scheduling. Agent I/O lives in rainbow-agents.

mod relay;
mod state;
mod team;
mod worktree;

pub use relay::{RelayIn, RelayOut, relay};
pub use team::{TeamIn, team_start};

use rainbow_agents::TurnResult;
use rainbow_types::{AgentSlot, ContractError, DEFAULT_TIMEOUT_SEC, Kind, new_id};

fn preset_grok(slot: &mut AgentSlot) -> Result<(), ContractError> {
    if slot.kind == Kind::Grok && slot.session.is_none() {
        slot.session = Some(new_id()?);
        slot.preset = true;
    }
    Ok(())
}

fn timeout_secs(seconds: u64) -> u64 {
    if seconds == 0 {
        DEFAULT_TIMEOUT_SEC
    } else {
        seconds
    }
}

fn turn_error(result: &TurnResult) -> Option<ContractError> {
    if result.cancelled {
        Some(ContractError::Cancelled)
    } else if result.timed_out {
        Some(ContractError::Timeout)
    } else if result.exit.is_some_and(|exit| exit != 0)
        || (result.exit.is_none() && result.outcome.is_error)
    {
        Some(ContractError::AgentFailed {
            exit: result.exit,
            message: result.outcome.error.clone().unwrap_or_default(),
        })
    } else if result.outcome.is_error {
        let message = result.outcome.error.clone().unwrap_or_default();
        if message == ContractError::EmptyReply.to_string() {
            Some(ContractError::EmptyReply)
        } else {
            Some(ContractError::Parse(message))
        }
    } else {
        None
    }
}
