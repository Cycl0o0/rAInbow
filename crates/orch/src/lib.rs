//! Runs agents for the frontends: single questions, relays, teams, rooms and councils.
//! Every piece of work is a run in the store, with tasks and events that anyone can follow.

mod ask;
mod council;
mod relay;
mod room;
mod run;
mod team;
mod turn;
mod worktree;

pub use ask::{Ask, AskIn, AskOut, Resume, ask, ask_prepare};
pub use council::{
    Council, CouncilIn, CouncilOut, CouncilPlan, SeatPlan, Tally, Work, council, council_plan,
    council_prepare,
};
pub use relay::{Relay, RelayIn, RelayOut, RelayReply, relay, relay_prepare, relay_preview};
pub use room::{
    CouncilRules, RoomNew, Say, SayFailure, SayIn, SayOut, Seat, room_create, room_dismiss,
    room_invite, room_member, room_set_brief, room_set_role, room_set_topic, say, say_prepare,
};
pub use team::{PlanTask, Team, TeamIn, TeamPlan, team, team_plan, team_prepare};
