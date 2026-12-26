# Rooms and councils

## Rooms

A room has a name, an optional topic, a working directory, a permission mode (`safe` or `full`) and up to 16 members. A member is an agent with a seat: a name, the CLI it runs on, optionally a model, a role and a brief. The same CLI can sit in a room several times under different names.

```sh
rainbow room create design claude=opus reviewer:codex --topic "The cache layer"
rainbow room invite design grok --role critic --brief "Look for what breaks under load"
```

A member is written `[NAME:]KIND[=MODEL]`. Without a name it is called after its CLI (`Claude`), or after its role when it is invited with one (`critic`).

Every member keeps its own conversation with its CLI, so it remembers what it said earlier in the room. What it has not seen, it is told: each time a member speaks, it first reads the messages that came in since its last turn, by whom, and the topic of the room. A member that joins late reads what was said before it came, the most recent 400 messages at most.

### Speaking

```sh
rainbow room say design "What should we cache, and where?"
rainbow room say design --to reviewer,critic "Objections?"
rainbow room say design --relay --rounds 6 --agree 2 "Settle on one design."
```

- A plain `say` is a round: every member answers once, in seat order, and each one sees the answers given before its own. `--to` limits the round to the members named. Without `--to`, a message that mentions members as `@name` goes to those, in the order they are mentioned; `@everyone` is the whole room.
- `--relay` lets the members go on in turns after the first round. A member that considers the matter settled ends its message with the line `<<RAINBOW_DONE>>`; when `--agree` members in a row have done so, or after `--rounds` turns, the relay stops.
- `--council` puts a motion to the vote, see below.

A room runs one thing at a time. A second `say` while the first is running is refused with `busy`; `rainbow run cancel` stops the first.

A member whose CLI fails or is not installed is skipped and reported; the others go on. A round in which nobody answered fails.

### Changing a room

```sh
rainbow room model design reviewer gpt-6.2-sol   # "default": the CLI's own
rainbow room role design reviewer fact_checker   # "none" takes the role away
rainbow room brief design Claude "Keep it small"
rainbow room dismiss design critic
rainbow room topic design "Something else"
rainbow room close design     # no more messages; reopen undoes it
rainbow room delete design    # the transcript goes, the runs stay on record
rainbow room export design --format md|json
```

Changing a member's model takes effect at its next turn and keeps its conversation. A dismissed member leaves its messages in the transcript.

## Councils

A council is a room in which every member holds a role, one of them the chair, and which decides a motion by a fixed procedure.

```sh
rainbow council run "Adopt a write-through cache for the session store?"
rainbow council run --mode expert --agents claude=opus,codex,agy "..."
rainbow council run --agents chair:claude=opus,critic:grok,engineer:codex "..."
rainbow council run --file council.toml
```

### Procedure

1. **Positions.** Every member but the chair answers the motion from its role, in parallel (`--parallelism`, 3 at a time by default) and without seeing the other answers.
2. **Proposal.** The chair reads all positions and writes one proposal.
3. **Vote.** The other members vote on the proposal, again without seeing each other's votes. A vote is a reply that ends with the line `VOTE: APPROVE` or `VOTE: REJECT`. A reply without that line, or a member that does not answer, counts as not approving.
4. **Decision.** If the share of approving members reaches the threshold (66% by default, `--threshold 0.5` to `1`), the proposal carries. If not, the chair revises it with the objections and the vote is repeated. After the last round (`--rounds`, at most 8) the chair decides alone; the record then says "ruled", not "carried", and lists who was against.
5. **Carrying it out** (only with `--execute`). One member does the work in the room's directory, another checks it and ends with `VERDICT: PASS` or `VERDICT: FAIL`. After a `FAIL` the first member is given the findings and fixes them, at most twice. The run fails if the work never passes.

The chair drafts and does not vote. Who carries out: the member with the role `executor`, else `engineer`, else the first voting member. Who reviews: the first of `final_reviewer`, `quality_assurance`, `critic`, `security_auditor`, `devils_advocate` that is not the one who did the work, else the chair.

In steps 1 to 4 the members are told not to change files. That is an instruction to the agent, not a restriction rAInbow can enforce: the CLIs run in the mode of the room (`safe` or `full`) in every step.

The command prints the decision and a summary on standard error:

```
Carried in round 2: 5 of 6 approve the proposal of chair.
Against: critic.
The council sits in room cache. Put another motion with: rainbow room say cache --council MOTION
```

`rainbow room show ROOM` shows the whole debate, each message marked as position, proposal, vote, ruling, work or review.

### Line-ups

| mode | seats | voting rounds | roles |
|---|---|---|---|
| `express` | 3 | 1 | chair, engineer, critic |
| `standard` (default) | 5 | 2 | chair, architect, engineer, researcher, critic |
| `advanced` | 7 | 3 | the above, strategist, security_auditor |
| `expert` | 10 | 4 | the above, analyst, fact_checker, devils_advocate |
| `grand` | 14 | 5 | the above, resource_manager, executor, creative_thinker, ethics_advisor |
| `adaptive` | chair + 2 to 6 | 2 | the chair is first asked which roles the motion needs |

`--agents` says who sits, in one of two ways:

- `KIND[=MODEL]` entries are lent to the line-up of the mode and go round its seats in order, the chair first: `--agents claude,codex` on a council of five seats Claude, Codex, Claude, Codex, Claude.
- `ROLE:KIND[=MODEL]` entries are the council: exactly these seats, in these roles, and no mode. Every entry needs a role then; a list that mixes the two forms is refused.

Without `--agents`, every installed CLI is lent to the line-up. If the chair of an adaptive council names no usable roles, the standard line-up sits.

`rainbow council check [options]` prints who would sit and by which rules, and runs nothing.

### Roles

`rainbow council roles` lists them with what each looks at:

| role | division | looks at |
|---|---|---|
| `chair` | process | Hears every side and turns them into one proposal |
| `strategist` | strategy | Where this leads and what to leave out |
| `architect` | strategy | Structure, interfaces and the cost of change |
| `resource_manager` | strategy | Time, effort, money and dependencies |
| `researcher` | research | What is already known, with sources |
| `analyst` | research | Evidence, numbers and like-for-like comparison |
| `fact_checker` | research | Which claims hold up and which nobody checked |
| `engineer` | engineering | How it gets built and tested |
| `executor` | engineering | Concrete steps and what done looks like |
| `creative_thinker` | engineering | The option nobody proposed |
| `critic` | oversight | Gaps, assumptions and missing cases |
| `devils_advocate` | oversight | The best case against the majority |
| `security_auditor` | oversight | What can be abused or broken |
| `ethics_advisor` | oversight | Who is affected and how |
| `mediator` | process | Common ground between the sides |
| `quality_assurance` | process | How we will know it works |
| `final_reviewer` | process | The last look before it ships |

A role is a short instruction that goes in front of everything the member is asked. A member's brief is added to it. A role that is not in this list can be used in a council file or with `room invite --role`, and then needs a brief, since rAInbow has nothing to say for it.

### Council file

```toml
schema = 1
goal = "Pick a queue for the job runner"   # optional: the motion can be given on the command line
name = "queue"                             # the room; made up when left out
mode = "standard"                          # ignored when [[member]] entries are given
rounds = 3
parallelism = 3
execute = false
dir = "."
auto = "safe"
timeout_sec = 900

[consensus]
threshold = 0.75

[models]
codex = "gpt-6.2-sol"                      # for every codex member that names no model

[[member]]
kind = "claude"
role = "chair"
model = "opus"

[[member]]
kind = "codex"
role = "engineer"

[[member]]
id = "skeptic"                             # the member's name; its role when left out
kind = "grok"
role = "devils_advocate"
brief = "Argue for doing nothing."
```

Instead of `[[member]]` entries, `agents = ["claude=opus", "codex"]` fills the seats of `mode` the way `--agents` does; a file has one or the other. A file with members needs at least two of them and cannot be combined with `--agents` or with the adaptive mode. Unknown keys are refused. The other options on the command line override the file.

### What a council does not do

- It cannot be paused and resumed; `rainbow run cancel` stops it, and the positions and votes given so far stay in the transcript.
- There is one way to decide: a share of approving votes, with the chair's ruling as the fallback. There are no weighted votes and no veto.
- Members do not talk to each other between the steps. A debate in turns is what `room say --relay` is for, in the same room, before or after a motion.
- It does not check that an agent stayed within its role, or that it kept its hands off the files while deliberating.
