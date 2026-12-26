use std::path::Path;

use super::*;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn stop_token_only_at_end() {
    for text in [
        "Done.\n\n<<RAINBOW_DONE>>",
        "all good\n<<RAINBOW_DONE>>\n",
        "Complete. <<RAINBOW_DONE>>.",
        "ok\n\n`<<RAINBOW_DONE>>`",
        "**<<RAINBOW_DONE>>**",
        "shipping it <<RAINBOW_DONE>> ✅",
    ] {
        assert!(signals_done(text), "{text}");
    }
    for text in [
        "…holding the token.\n\n<<RAINBOW_DONE>> is **not** emitted yet.",
        "I do not accept the prior `<<RAINBOW_DONE>>` — a shipped ARG…",
        "<<RAINBOW_DONE>> — withholding this token; goal not met.",
        "nothing to see here",
        "Reminder: end with <<RAINBOW_DONE>> only when finished. I'm not finished.",
        "<<RAINBOW_DONE>> é",
    ] {
        assert!(!signals_done(text), "{text}");
    }
}

#[test]
fn pass_through_arguments_are_an_allowlist() {
    for (kind, tokens) in [
        (Kind::Claude, vec!["--debug", "--max-budget-usd", "0.5"]),
        (Kind::Claude, vec!["--append-system-prompt", "keep spaces"]),
        (Kind::Claude, vec!["--effort", "xhigh"]),
        (Kind::Codex, vec!["--effort", "minimal"]),
        (Kind::Agy, vec!["--effort", "high"]),
        (Kind::Grok, vec!["--no-memory", "--no-plan"]),
        (Kind::Opencode, vec![]),
    ] {
        assert!(validate_pass(kind, &strings(&tokens)).is_ok(), "{tokens:?}");
    }
    for (kind, tokens) in [
        (Kind::Claude, vec!["--dangerously-skip-permissions"]),
        (Kind::Codex, vec!["--search"]),
        (Kind::Codex, vec!["-C"]),
        (Kind::Codex, vec!["--effort", "enormous"]),
        (Kind::Claude, vec!["--append-system-prompt", "-x"]),
        (Kind::Claude, vec!["--max-budget-usd", "1e3"]),
        (Kind::Claude, vec!["--max-budget-usd"]),
        (Kind::Agy, vec!["--effort", "ultracode"]),
        (Kind::Grok, vec!["--effort", "high"]),
        (Kind::Opencode, vec!["--auto"]),
    ] {
        assert!(
            matches!(
                validate_pass(kind, &strings(&tokens)),
                Err(Error::BadPass(_))
            ),
            "{tokens:?}"
        );
    }
}

#[test]
fn command_lines_per_cli() {
    let dir = Path::new("/work");
    let last = Path::new("/work/last");
    let mut slot = AgentSlot::new(Kind::Codex, "a");
    let args = |slot: &AgentSlot, prompt: &str| {
        build_args(slot, prompt, Auto::Safe, dir, Some(last), 3).map(|argv| argv.args)
    };
    assert_eq!(
        args(&slot, "hello").unwrap(),
        [
            "-C",
            "/work",
            "--sandbox",
            "workspace-write",
            "exec",
            "--json",
            "-o",
            "/work/last",
            "--skip-git-repo-check",
            "hello"
        ]
    );
    slot.session = Some("thread".into());
    slot.model = Some("gpt-6.2-sol".into());
    assert!(args(&slot, "-x").is_err());
    assert_eq!(
        &args(&slot, "hello").unwrap()[9..],
        ["-m", "gpt-6.2-sol", "resume", "thread", "hello"]
    );

    let mut slot = AgentSlot::new(Kind::Claude, "a");
    assert!(args(&slot, "-x").is_ok());
    slot.model = Some("opus[1m]".into());
    let got = args(&slot, "hi").unwrap();
    assert_eq!(
        got,
        [
            "-p",
            "hi",
            "--output-format",
            "json",
            "--model",
            "opus[1m]",
            "--permission-mode",
            "acceptEdits"
        ]
    );
    // `default` and an unset model both leave the flag out.
    slot.model = Some(DEFAULT_MODEL.into());
    assert!(!args(&slot, "hi").unwrap().contains(&"--model".to_owned()));
    for bad in ["--dangerously-skip-permissions", "", "a b", "x;y", "-m"] {
        slot.model = Some(bad.into());
        assert!(
            matches!(args(&slot, "hi"), Err(Error::BadModel(_))),
            "{bad}"
        );
    }

    let mut slot = AgentSlot::new(Kind::Opencode, "a");
    slot.model = Some("openrouter/anthropic/claude-sonnet-5.5#high".into());
    assert!(args(&slot, "-x").is_err());
    assert_eq!(
        args(&slot, "hi").unwrap(),
        [
            "run",
            "--format",
            "json",
            "--archived",
            "--model",
            "openrouter/anthropic/claude-sonnet-5.5#high",
            "hi"
        ]
    );

    let mut slot = AgentSlot::new(Kind::Grok, "a");
    slot.has_run = true;
    assert!(matches!(args(&slot, "hi"), Err(Error::MissingSession)));
    slot.session = Some("id".into());
    assert!(args(&slot, "hi").unwrap().contains(&"--resume".to_owned()));

    let full = build_args(
        &AgentSlot::new(Kind::Agy, "a"),
        "hi",
        Auto::Full,
        dir,
        None,
        0,
    )
    .unwrap();
    assert_eq!(
        full.args,
        [
            "-p",
            "hi",
            "--output-format",
            "json",
            "--print-timeout",
            "900s",
            "--dangerously-skip-permissions"
        ]
    );
}

#[test]
fn replies_per_cli() {
    let claude = parse_claude(
        r#"{"result":"claude-ok","session_id":"ses_claude","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4},"modelUsage":{"claude-haiku-5":{"outputTokens":2},"claude-opus-5-5":{"outputTokens":40}}}"#,
    );
    assert_eq!(claude.text, "claude-ok");
    assert_eq!(claude.session.as_deref(), Some("ses_claude"));
    assert_eq!(claude.stats, "$0.0100 in 3 / out 4 tok");
    assert_eq!(claude.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(claude.fault, None);
    let failed = parse_claude(
        r#"{"type":"result","subtype":"error_max_turns","is_error":true,"errors":["too many turns"],"session_id":"s"}"#,
    );
    assert_eq!(failed.fault, Some(Fault::Reported("too many turns".into())));
    assert_eq!(parse_claude("").fault, Some(Fault::Empty));

    let codex = parse_codex(
        "{\"type\":\"thread.started\",\"thread_id\":\"thr_codex\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"other\"}}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":6}}",
        "codex-ok",
    );
    assert_eq!(codex.text, "codex-ok");
    assert_eq!(codex.session.as_deref(), Some("thr_codex"));
    assert_eq!(codex.stats, "in 5 / out 6 tok");
    let codex = parse_codex(
        r#"{"type":"turn.failed","error":{"message":"Unknown model"}}"#,
        "",
    );
    assert_eq!(codex.fault, Some(Fault::Reported("Unknown model".into())));

    let agy =
        parse_agy(r#"{"conversation_id":"conv_agy","status":"SUCCESS","response":"agy-ok\n"}"#);
    assert_eq!(agy.text, "agy-ok");
    assert_eq!(agy.fault, None);
    assert_eq!(
        parse_agy(r#"{"status":"ERROR","response":"","error":"quota"}"#).fault,
        Some(Fault::Reported("quota".into()))
    );
    assert!(matches!(
        parse_agy("not json").fault,
        Some(Fault::Malformed(_))
    ));

    let grok = parse_grok("\u{1b}[1mgrok-ok\u{1b}[0m\n", Some("session"));
    assert_eq!(grok.text, "grok-ok");
    assert_eq!(grok.session.as_deref(), Some("session"));

    let opencode = parse_opencode(
        "{\"type\":\"step_start\",\"sessionID\":\"ses_oc\"}\n{\"type\":\"text\",\"part\":{\"text\":\"opencode-ok\"}}",
    );
    assert_eq!(opencode.text, "opencode-ok");
    assert_eq!(opencode.session.as_deref(), Some("ses_oc"));
    assert_eq!(opencode.fault, None);
    assert_eq!(
        parse_opencode(r#"{"type":"text","part":{"text":""}}"#).fault,
        Some(Fault::Empty)
    );
    assert!(matches!(
        parse_opencode(r#"{"type":"step_start"}"#).fault,
        Some(Fault::Malformed(_))
    ));
    // Output that is not JSON at all is taken as the reply, even when it is a number.
    assert_eq!(parse_opencode("42\n").text, "42");
    assert_eq!(tail_one_line("a\nbcdef", 3), "…def");
}

#[test]
fn model_listings_per_cli() {
    assert_eq!(
        parse_model_list(
            Kind::Agy,
            "Available models:\ngemini-4-neon-high  Gemini Neon (High)\nclaude-opus-5-5-high   Claude Opus 5.5 (High)\n"
        ),
        [
            (
                "gemini-4-neon-high".to_owned(),
                Some("Gemini Neon (High)".to_owned())
            ),
            (
                "claude-opus-5-5-high".to_owned(),
                Some("Claude Opus 5.5 (High)".to_owned())
            ),
        ]
    );
    assert_eq!(
        parse_model_list(
            Kind::Opencode,
            "anthropic/claude-sonnet-5-5\nopenai/gpt-6.1-sol\nnot a model\n"
        ),
        [
            ("anthropic/claude-sonnet-5-5".to_owned(), None),
            ("openai/gpt-6.1-sol".to_owned(), None),
        ]
    );
    assert_eq!(
        parse_model_list(
            Kind::Codex,
            r#"{"models":[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","visibility":"list"},{"slug":"codex-auto-review","visibility":"hide"}]}"#
        ),
        [("gpt-6.2-sol".to_owned(), Some("GPT-6.2 Sol".to_owned()))]
    );
    assert_eq!(
        parse_model_list(
            Kind::Grok,
            "Models:\n  * grok-build (default)\n  * grok-4.7\n"
        ),
        [
            ("grok-build".to_owned(), None),
            ("grok-4.7".to_owned(), None)
        ]
    );
    assert!(parse_model_list(Kind::Claude, "opus\n").is_empty());
}

#[test]
fn agent_specs_and_names() {
    assert_eq!(
        AgentSpec::parse("codex").unwrap(),
        AgentSpec::of(Kind::Codex)
    );
    let spec = AgentSpec::parse(" reviewer:Claude=opus[1m] ").unwrap();
    assert_eq!(
        (spec.name.as_deref(), spec.kind, spec.model.as_deref()),
        (Some("reviewer"), Kind::Claude, Some("opus[1m]"))
    );
    let spec = AgentSpec::parse("opencode=ollama/llama3:8b").unwrap();
    assert_eq!(spec.model.as_deref(), Some("ollama/llama3:8b"));
    assert!(matches!(
        AgentSpec::parse("gemini"),
        Err(Error::UnknownKind(_))
    ));
    assert!(matches!(
        AgentSpec::parse("claude=--help"),
        Err(Error::BadModel(_))
    ));
    assert!(matches!(
        AgentSpec::parse("you:claude"),
        Err(Error::BadName(_))
    ));
    assert!(matches!(
        AgentSpec::parse("a b:claude"),
        Err(Error::BadName(_))
    ));

    let from_json: Vec<AgentSpec> = serde_json::from_str(
        r#"["claude=sonnet", {"kind":"codex","name":"builder","model":"gpt-6.2-sol"}]"#,
    )
    .unwrap();
    assert_eq!(from_json[0].model.as_deref(), Some("sonnet"));
    assert_eq!(from_json[1].name.as_deref(), Some("builder"));
    assert!(serde_json::from_str::<AgentSpec>(r#"{"kind":"codex","flag":"-x"}"#).is_err());

    let specs: Vec<AgentSpec> = ["codex", "claude", "codex", "lead:agy"]
        .iter()
        .map(|s| AgentSpec::parse(s).unwrap())
        .collect();
    assert_eq!(
        roster_names(&specs).unwrap(),
        ["Codex", "Claude", "Codex-2", "lead"]
    );
    let clash = [
        AgentSpec::parse("claude:codex").unwrap(),
        AgentSpec::of(Kind::Claude),
    ];
    assert!(matches!(roster_names(&clash), Err(Error::Exists(_))));
}

#[test]
fn models_are_shown_with_the_agent() {
    for (model, title) in [
        ("claude-opus-5-5", "Claude Opus 5.5"),
        ("claude-sonnet-4-5-20250929", "Claude Sonnet 4.5"),
        ("gpt-6.2-sol", "GPT-6.2 Sol"),
        ("gpt-5", "GPT-5"),
        ("gpt-4o-2024-08-06", "GPT-4o"),
        ("o4-mini", "o4 Mini"),
        ("gemini-4-neon-high", "Gemini 4 Neon High"),
        ("grok-4.7", "Grok 4.7"),
        ("opus[1m]", "Opus [1m]"),
        (
            "anthropic/claude-sonnet-5-5#high",
            "anthropic/claude-sonnet-5-5#high",
        ),
    ] {
        assert_eq!(model_title(model), title);
    }
    for (kind, model, display, title) in [
        (
            Kind::Claude,
            Some("claude-opus-5-5"),
            None,
            "Claude (Opus 5.5)",
        ),
        (Kind::Claude, Some("sonnet"), None, "Claude (Sonnet)"),
        (Kind::Claude, None, None, "Claude (default model)"),
        (
            Kind::Codex,
            Some("gpt-6.2-sol"),
            None,
            "Codex (ChatGPT, GPT-6.2 Sol)",
        ),
        (Kind::Codex, None, None, "Codex (ChatGPT, default model)"),
        (Kind::Codex, Some("llama3"), None, "Codex (Llama3)"),
        (
            Kind::Agy,
            Some("gemini-4-neon-high"),
            None,
            "Antigravity (Gemini 4 Neon High)",
        ),
        (
            Kind::Agy,
            Some("gemini-4-neon-high"),
            Some("Gemini Neon (High)"),
            "Antigravity (Gemini Neon High)",
        ),
        (
            Kind::Agy,
            Some("claude-opus-5-5-high"),
            None,
            "Antigravity (Claude Opus 5.5 High)",
        ),
        (Kind::Agy, None, None, "Antigravity (Gemini, default model)"),
        (Kind::Grok, Some("grok-4.7"), None, "Grok (4.7)"),
        (
            Kind::Opencode,
            Some("anthropic/claude-sonnet-5-5"),
            None,
            "OpenCode (anthropic/claude-sonnet-5-5)",
        ),
        (Kind::Opencode, None, None, "OpenCode (default model)"),
    ] {
        assert_eq!(agent_title(kind, model, display), title);
    }

    let catalog = Catalog::new(
        [
            (
                Kind::Codex,
                AgentPref {
                    default_model: Some("gpt-6.2-sol".into()),
                    observed_default: None,
                },
            ),
            (
                Kind::Claude,
                AgentPref {
                    default_model: None,
                    observed_default: Some("claude-opus-5-5".into()),
                },
            ),
        ],
        vec![ModelRow {
            kind: Kind::Claude,
            model: "sonnet".into(),
            label: None,
            resolved: Some("claude-sonnet-5".into()),
            source: ModelSource::Used,
            used_at: None,
        }],
    );
    assert_eq!(
        catalog.choose(Kind::Codex, None).as_deref(),
        Some("gpt-6.2-sol")
    );
    assert_eq!(catalog.choose(Kind::Codex, Some("default")), None);
    assert_eq!(
        catalog.choose(Kind::Codex, Some("gpt-5.5")).as_deref(),
        Some("gpt-5.5")
    );
    assert_eq!(catalog.choose(Kind::Grok, None), None);
    assert_eq!(catalog.title(Kind::Claude, None), "Claude (Opus 5.5)");
    assert_eq!(
        catalog.title(Kind::Claude, Some("sonnet")),
        "Claude (Sonnet 5)"
    );
    assert_eq!(catalog.title(Kind::Grok, None), "Grok (default model)");
}

#[test]
fn prompts() {
    let mut slot = AgentSlot::new(Kind::Codex, "Codex");
    let opening = frame_relay(
        &slot,
        &RelayTurn {
            goal: "ship it",
            team: "Claude, Codex",
            mode: RelayMode::Review,
            index: 1,
            previous: None,
        },
    );
    assert!(opening.contains("Role: reviewer") && opening.ends_with("then hand off."));
    slot.has_run = true;
    let later = frame_relay(
        &slot,
        &RelayTurn {
            goal: "ship it",
            team: "Claude, Codex",
            mode: RelayMode::Review,
            index: 1,
            previous: Some(("Claude", "done")),
        },
    );
    assert!(later.starts_with("Your turn, Codex.") && later.contains("Claude said:"));

    let unseen = [("you", "hello"), ("Claude", "hi")];
    let mut turn = RoomTurn {
        name: "Codex",
        room: "lab",
        topic: "parser",
        brief: "review only",
        dir: "/work",
        others: &["Claude"],
        first: true,
        unseen: &unseen,
        role: None,
        ask: RoomAsk::Reply,
    };
    let first = frame_room(&turn);
    assert!(first.starts_with("You are Codex, in the room \"lab\" with Claude and the operator."));
    assert!(first.contains("Topic of the room: parser\nYour brief: review only\n"));
    assert!(first.contains("\n[you]\nhello\n\n[Claude]\nhi\n"));
    assert!(first.ends_with("\nYour turn, Codex."));
    turn.role = Some(("Critic", "Find the gaps."));
    turn.ask = RoomAsk::Vote;
    let vote = frame_room(&turn);
    assert!(vote.contains(
        "Topic of the room: parser\nYour role here: Critic. Find the gaps.\nYour brief:"
    ));
    assert!(vote.contains("\nVOTE: APPROVE\nVOTE: REJECT\n"));
    turn.role = Some(("dba", ""));
    assert!(frame_room(&turn).contains("\nYour role here: dba.\nYour brief:"));
    turn.first = false;
    turn.ask = RoomAsk::Relay;
    let later = frame_room(&turn);
    assert!(later.starts_with("Since your last turn in the room:"));
    assert!(later.contains(STOP_TOKEN));
    let big = "x".repeat(PROMPT_CLAMP / 2);
    let unseen = [
        ("you", "old"),
        ("Claude", big.as_str()),
        ("you", big.as_str()),
    ];
    turn.unseen = &unseen;
    let clamped = frame_room(&turn);
    assert!(clamped.contains("[1 earlier message left out]") && !clamped.contains("old"));
    let huge = "y".repeat(PROMPT_CLAMP * 2);
    let unseen = [("Claude", big.as_str()), ("you", huge.as_str())];
    turn.unseen = &unseen;
    let clamped = frame_room(&turn);
    assert!(clamped.contains("…[truncated]") && clamped.len() < PROMPT_CLAMP + 1000);

    assert_eq!(frame_handoff("do it", &[]), "do it");
    let handed = frame_handoff("do it", &[("plan", "step one")]);
    assert!(
        handed.contains("[plan]\n\"\"\"\nstep one\n\"\"\"")
            && handed.ends_with("Your task:\ndo it")
    );
}

#[test]
fn team_files() {
    let text = "schema=1\ngoal='goal'\n[[task]]\nid='a'\nkind='codex'\nprompt='go'\ndepends=['b']\n[[task]]\nid='b'\nkind='claude'\nprompt='go'\ndepends=['a']\n";
    assert!(matches!(parse_team(text), Err(Error::Cycle(_))));
    let text = "schema = 1\ngoal = 'goal'\nhandoff = true\n[models]\nclaude = 'opus'\n\n[[task]]\nid = 'plan'\nkind = 'claude'\nprompt = 'plan'\n\n[[task]]\nid = 'build'\nkind = 'codex'\nprompt = 'build'\ndepends = ['plan']\ntimeout_sec = 30\n\n[[task]]\nid = 'check'\nkind = 'claude'\nmodel = 'sonnet'\nprompt = 'check'\ndepends = ['plan']\n";
    let file = parse_team(text).unwrap();
    assert!(file.handoff);
    assert_eq!(file.model_for(&file.task[0]), Some("opus"));
    assert_eq!(file.model_for(&file.task[1]), None);
    assert_eq!(file.model_for(&file.task[2]), Some("sonnet"));
    assert_eq!(file.task[1].timeout_sec, Some(30));
    let stages: Vec<Vec<&str>> = file
        .stages()
        .iter()
        .map(|stage| stage.iter().map(|t| t.id.as_str()).collect())
        .collect();
    assert_eq!(stages, [vec!["plan"], vec!["build", "check"]]);
    // Tasks never continue a conversation, so several can run on the same CLI.
    assert!(parse_team(&text.replace("'claude'", "'agy'")).is_ok());

    for (broken, needle) in [
        (
            text.replace("depends = ['plan']", "depends = ['nope']"),
            "does not exist",
        ),
        (
            text.replace("id = 'check'", "id = 'plan'"),
            "duplicate task id",
        ),
        (text.replace("handoff = true", "handof = true"), "line 3"),
        (text.replace("kind = 'codex'", "kind = 'gemini'"), "line"),
        (text.replace("schema = 1", "schema = 7"), "schema 7"),
    ] {
        match parse_team(&broken) {
            Err(Error::BadTeam(message)) => assert!(message.contains(needle), "{message}"),
            other => panic!("expected a team error, got {other:?}"),
        }
    }
    assert!(matches!(
        parse_team(&text.replace("model = 'sonnet'", "model = '-x'")),
        Err(Error::BadModel(_))
    ));
    assert!(matches!(
        parse_team(&text.replace("prompt = 'build'", "prompt = ' '")),
        Err(Error::MissingPrompt)
    ));
}

#[test]
fn directories_tokens_and_ids() {
    assert_eq!(risky_dir(Path::new("/")), Some(RiskyReason::Root));
    assert!(matches!(
        check_work_dir(Path::new("/")),
        Err(Error::RiskyDir {
            reason: RiskyReason::Root,
            ..
        })
    ));
    assert!(tokens_equal(b"abcd", b"abcd"));
    assert!(!tokens_equal(b"abcd", b"abce"));
    assert!(!tokens_equal(b"abcd", b"abc"));
    assert!(clamp_parallelism(0).is_err());
    assert_eq!(clamp_parallelism(6).unwrap(), 6);
    assert!(clamp_parallelism(7).is_err());
    assert_eq!(new_token().unwrap().len(), 64);
    let id = new_id().unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
    assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
    for name in ["lab", "Room-2", "a.b_c"] {
        assert!(validate_name(name).is_ok(), "{name}");
    }
    for name in ["", "-x", "has space", "All", "é", &"x".repeat(41)] {
        assert!(validate_name(name).is_err(), "{name}");
    }
}

#[test]
fn utc_bounds_and_leap_day() {
    assert_eq!(utc(-1), "1969-12-31T23:59:59Z");
    assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(utc(4_107_542_400), "2100-03-01T00:00:00Z");
    for seconds in [
        -1,
        0,
        951_782_400,
        951_868_799,
        4_107_542_400,
        1_798_243_200,
    ] {
        assert_eq!(parse_utc(&utc(seconds)), Some(seconds));
    }
    for text in [
        "",
        "2026-12-26",
        "2026-13-01T00:00:00Z",
        "2026-12-26T24:00:00Z",
        "2026-12-26 08:00:00Z",
        "+026-12-26T08:00:00Z",
    ] {
        assert_eq!(parse_utc(text), None, "{text}");
    }
}

#[test]
fn errors_have_stable_codes_and_plain_messages() {
    assert_eq!(Error::Cancelled.code(), "cancelled");
    assert_eq!(
        Error::AgentFailed {
            exit: Some(2),
            message: "boom".into()
        }
        .to_string(),
        "Agent exited with status 2: boom"
    );
    assert_eq!(
        Error::AgentFailed {
            exit: None,
            message: String::new()
        }
        .to_string(),
        "Agent stopped abnormally"
    );
    assert_eq!(Error::not_found("Run abc").to_string(), "Run abc not found");
    assert_eq!(Fault::Empty.into_error(), Error::EmptyReply);
}

#[test]
fn council_roles_votes_and_files() {
    assert_eq!(persona("Devil's Advocate").unwrap().id, "devils_advocate");
    assert_eq!(persona("software_engineer").unwrap().id, "engineer");
    assert_eq!(
        persona(" Security-Auditor ").unwrap().title,
        "Security Auditor"
    );
    assert!(persona("plumber").is_none());
    assert_eq!(validate_role("Critic", false).unwrap(), "critic");
    assert_eq!(
        validate_role("release manager", true).unwrap(),
        "release manager"
    );
    assert!(matches!(
        validate_role("release manager", false),
        Err(Error::BadRole(_))
    ));
    assert!(matches!(
        validate_role("bad/role", true),
        Err(Error::BadRole(_))
    ));
    assert_eq!(role_title("fact_checker"), "Fact Checker");
    assert_eq!(role_title("release manager"), "release manager");

    for mode in CouncilMode::ALL {
        let roster = mode.roster();
        assert_eq!(roster[0], CHAIR);
        assert!(roster.len() <= ROOM_MAX_MEMBERS && mode.rounds() <= COUNCIL_MAX_ROUNDS);
        assert!(
            roster
                .iter()
                .all(|role| persona(role).is_some_and(|p| p.id == *role))
        );
    }
    let ids: Vec<&str> = PERSONAS.iter().map(|p| p.id).collect();
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len());
    assert!(ids.iter().all(|id| validate_name(id).is_ok()));

    let seat = |name: Option<&str>, role: Option<&str>| AgentSpec {
        name: name.map(str::to_owned),
        role: role.map(str::to_owned),
        ..AgentSpec::of(Kind::Codex)
    };
    assert_eq!(
        roster_names(&[
            seat(None, Some("critic")),
            seat(None, Some("Critic")),
            seat(Some("Ada"), Some("chair")),
            seat(None, Some("release manager")),
            seat(None, None),
            seat(None, None),
        ])
        .unwrap(),
        [
            "critic",
            "critic-2",
            "Ada",
            "release_manager",
            "Codex",
            "Codex-2"
        ]
    );
    assert!(matches!(
        roster_names(&[seat(Some("a"), Some("critic")), seat(Some("A"), None)]),
        Err(Error::Exists(_))
    ));

    assert_eq!(parse_vote("Fine by me.\nVOTE: APPROVE"), Some(true));
    assert_eq!(
        parse_vote("**Vote: reject** - the cache is unbounded\n"),
        Some(false)
    );
    assert_eq!(
        parse_vote("VOTE: APPROVE\nOn reflection:\n> `VOTE : REJECT`\n\nthanks"),
        Some(false)
    );
    assert_eq!(parse_vote("I would vote for it, mostly."), None);
    assert_eq!(parse_vote("VOTE: MAYBE"), None);
    assert_eq!(parse_review("looks right\nVERDICT: PASS"), Some(true));
    assert_eq!(parse_review("verdict: fail"), Some(false));
    assert_eq!(parse_review("VOTE: APPROVE"), None);

    assert_eq!(approvals_needed(COUNCIL_THRESHOLD, 3), 2);
    assert_eq!(approvals_needed(COUNCIL_THRESHOLD, 4), 3);
    assert_eq!(approvals_needed(COUNCIL_THRESHOLD, 15), 10);
    assert_eq!(approvals_needed(100, 4), 4);
    assert_eq!(approvals_needed(50, 1), 1);
    assert_eq!(threshold_percent(0.8), Some(80));
    assert_eq!(threshold_percent(0.4), None);
    assert_eq!(threshold_percent(1.5), None);

    let picked = parse_roles(
        "Here they are:\n1. Architect: owns the structure\n- **Devil's Advocate** - tests it\n* chair\nsecurity_auditor\narchitect\nplumber\nQuality Assurance (tests)",
        3,
    );
    assert_eq!(
        picked.iter().map(|p| p.id).collect::<Vec<_>>(),
        ["architect", "devils_advocate", "security_auditor"]
    );
    assert!(parse_roles("no idea", 6).is_empty());

    let file = parse_council(
        "schema = 1\ngoal = 'Ship it?'\nmax_rounds = 3\nexecute = true\n[consensus]\nthreshold = 0.8\n[models]\nclaude = 'opus'\n[[member]]\nkind = 'claude'\nrole = 'chair'\n[[member]]\nid = 'sam'\nkind = 'codex'\nrole = 'software_engineer'\nmodel = 'gpt-6.2-sol'\n[[member]]\nkind = 'grok'\nrole = 'release manager'\nbrief = 'You own the release checklist.'\n",
    )
    .unwrap();
    assert_eq!(
        (file.rounds, file.consensus.threshold, file.execute),
        (Some(3), Some(0.8), true)
    );
    assert_eq!(file.member[1].id.as_deref(), Some("sam"));
    let lineup =
        parse_council("schema = 1\nmode = 'grand'\nagents = ['claude=opus', 'codex']\n").unwrap();
    assert_eq!(
        (lineup.mode, lineup.agents.len(), lineup.goal.as_str()),
        (Some(CouncilMode::Grand), 2, "")
    );

    let bad = |text: &str| parse_council(text).unwrap_err();
    assert!(matches!(bad("schema = 2\n"), Error::BadCouncil(_)));
    assert!(
        matches!(bad("schema = 1\nstrategy = 'evidence_weighted'\n"), Error::BadCouncil(m) if m.starts_with("line 2:"))
    );
    assert!(matches!(
        bad("schema = 1\nrounds = 9\n"),
        Error::BadCouncil(_)
    ));
    assert!(matches!(
        bad("schema = 1\n[consensus]\nthreshold = 0.2\n"),
        Error::BadCouncil(_)
    ));
    let one = "[[member]]\nkind = 'claude'\nrole = 'chair'\n";
    assert!(matches!(
        bad(&format!("schema = 1\n{one}")),
        Error::BadCouncil(_)
    ));
    assert!(
        matches!(bad(&format!("schema = 1\n{one}{one}")), Error::BadCouncil(m) if m.contains("one member"))
    );
    assert!(matches!(
        bad(&format!(
            "schema = 1\n{one}[[member]]\nid = 'chair'\nkind = 'grok'\nrole = 'critic'\n"
        )),
        Error::Exists(_)
    ));
    assert!(matches!(
        bad(&format!(
            "schema = 1\n{one}[[member]]\nkind = 'grok'\nrole = 'plumber'\n"
        )),
        Error::BadRole(_)
    ));
    assert!(matches!(
        bad(&format!(
            "schema = 1\nmode = 'adaptive'\n{one}[[member]]\nkind = 'grok'\nrole = 'critic'\n"
        )),
        Error::BadCouncil(_)
    ));
    assert!(matches!(
        bad(&format!(
            "schema = 1\nagents = ['claude']\n{one}[[member]]\nkind = 'grok'\nrole = 'critic'\n"
        )),
        Error::BadCouncil(_)
    ));

    let spec: AgentSpec =
        serde_json::from_str(r#"{"kind":"grok","role":"critic","name":"Vera"}"#).unwrap();
    assert_eq!(
        (spec.role.as_deref(), spec.name.as_deref()),
        (Some("critic"), Some("Vera"))
    );
    assert_eq!(AgentSpec::parse("critic:grok").unwrap().role, None);
}
