use super::*;

#[test]
fn stop_token_only_at_end() {
    for s in [
        "Done.\n\n<<RAINBOW_DONE>>",
        "all good\n<<RAINBOW_DONE>>\n",
        "Complete. <<RAINBOW_DONE>>.",
        "ok\n\n`<<RAINBOW_DONE>>`",
        "**<<RAINBOW_DONE>>**",
        "shipping it <<RAINBOW_DONE>> ✅",
    ] {
        assert!(signals_done(s), "{s}");
    }
    for s in [
        "…holding the token.\n\n<<RAINBOW_DONE>> is **not** emitted yet.",
        "I do not accept the prior `<<RAINBOW_DONE>>` — a shipped ARG…",
        "<<RAINBOW_DONE>> — withholding this token; goal not met.",
        "nothing to see here",
        "Reminder: end with <<RAINBOW_DONE>> only when finished. I'm not finished.",
        "<<RAINBOW_DONE>> é",
    ] {
        assert!(!signals_done(s), "{s}");
    }
}
#[test]
fn argument_whitelist() {
    assert!(
        validate_pass(
            Kind::Claude,
            &["--debug".into(), "--max-budget-usd".into(), "0.5".into()]
        )
        .is_ok()
    );
    assert!(validate_pass(Kind::Agy, &["--effort".into(), "high".into()]).is_ok());
    for (kind, tokens) in [
        (Kind::Claude, vec!["--dangerously-skip-permissions"]),
        (Kind::Codex, vec!["--search"]),
        (Kind::Codex, vec!["-C"]),
        (Kind::Claude, vec!["--append-system-prompt", "-x"]),
        (Kind::Claude, vec!["--max-budget-usd", "1e3"]),
    ] {
        assert!(
            validate_pass(
                kind,
                &tokens.into_iter().map(String::from).collect::<Vec<_>>()
            )
            .is_err()
        );
    }
}
#[test]
fn argv_and_positionals() {
    let mut slot = AgentSlot::new(Kind::Codex, "a");
    let dir = Path::new("/work");
    let last = Path::new("/work/last");
    let got = build_args(&slot, "hello", Auto::Safe, dir, Some(last), 3).unwrap();
    assert_eq!(
        got.args,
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
    assert!(build_args(&slot, "-x", Auto::Safe, dir, Some(last), 3).is_err());
    assert_eq!(
        &build_args(&slot, "hello", Auto::Safe, dir, Some(last), 3)
            .unwrap()
            .args[9..],
        ["resume", "thread", "hello"]
    );
    slot.kind = Kind::Claude;
    slot.session = None;
    assert!(build_args(&slot, "-x", Auto::Safe, dir, None, 3).is_ok());
    slot.kind = Kind::Opencode;
    assert!(build_args(&slot, "-x", Auto::Safe, dir, None, 3).is_err());
}
#[test]
fn parser_fixtures() {
    let c = parse_claude(
        r#"{"result":"claude-ok","session_id":"ses_claude","total_cost_usd":0.01,"usage":{"input_tokens":3,"output_tokens":4}}"#,
    );
    assert_eq!(c.text, "claude-ok");
    assert_eq!(c.session.as_deref(), Some("ses_claude"));
    assert!(!c.is_error);
    let c = parse_codex(
        "{\"type\":\"thread.started\",\"thread_id\":\"thr_codex\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"other\"}}",
        "codex-ok",
    );
    assert_eq!(c.text, "codex-ok");
    assert_eq!(c.session.as_deref(), Some("thr_codex"));
    let a = parse_agy(r#"{"conversation_id":"conv_agy","status":"SUCCESS","response":"agy-ok\n"}"#);
    assert_eq!(a.text, "agy-ok");
    assert!(!a.is_error);
    let g = parse_grok("grok-ok\n", Some("session"));
    assert_eq!(g.text, "grok-ok");
    assert_eq!(g.session.as_deref(), Some("session"));
    let o = parse_opencode(
        "{\"type\":\"step_start\",\"sessionID\":\"ses_oc\"}\n{\"type\":\"text\",\"part\":{\"text\":\"opencode-ok\"}}",
    );
    assert_eq!(o.text, "opencode-ok");
    assert_eq!(o.session.as_deref(), Some("ses_oc"));
    assert!(!o.is_error);
    assert!(parse_opencode(r#"{"type":"text","part":{"text":""}}"#).is_error);
}
#[test]
fn team_cycles_and_dependencies() {
    let text = "schema=1\ngoal='goal'\n[[task]]\nid='a'\nkind='codex'\nprompt='go'\ndepends=['b']\n[[task]]\nid='b'\nkind='claude'\nprompt='go'\ndepends=['a']\n";
    let mut file = parse_team(text).unwrap();
    assert!(matches!(validate_team(&file), Err(ContractError::Cycle(_))));
    file.task[1].depends.clear();
    assert!(validate_team(&file).is_ok());
    file.task[1].depends.push("missing".into());
    assert!(matches!(
        validate_team(&file),
        Err(ContractError::BadTeam(_))
    ));
}
#[test]
fn common_security() {
    assert_eq!(risky_dir(Path::new("/")), Some(RiskyReason::Root));
    assert!(matches!(
        check_work_dir(Path::new("/")),
        Err(ContractError::RiskyDir {
            reason: RiskyReason::Root,
            ..
        })
    ));
    assert!(check_bind("127.0.0.1").is_ok());
    assert!(check_bind("localhost").is_err());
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
    let j: serde_json::Value =
        serde_json::from_str(&error_json(&ContractError::Cancelled)).unwrap();
    assert_eq!(j["error"]["code"], "cancelled");
    assert!(j.get("data").is_none());
}
