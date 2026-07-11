// rAInbow-Code — make several AI coding CLIs collaborate (and challenge each other)
// on ONE shared project.
//
//	rainbow relay [flags] "goal"   run a multi-agent relay (default when no subcommand)
//	rainbow ask   <kind> "prompt"  delegate a single turn to one AI (claude|codex|agy|grok)
//	rainbow mcp                    run the MCP stdio server (exposes the AIs as tools)
//	rainbow install                register the MCP server + install the Claude skill
//
// Build:  go build -o rainbow .
package main

import (
	"context"
	"fmt"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	"rainbow-code/runner"
)

// ---- ANSI rainbow colors --------------------------------------------------

var rainbow = []string{
	"\x1b[38;5;203m", // red
	"\x1b[38;5;215m", // orange
	"\x1b[38;5;222m", // yellow
	"\x1b[38;5;120m", // green
	"\x1b[38;5;117m", // blue/cyan
	"\x1b[38;5;183m", // violet
}

const (
	cReset = "\x1b[0m"
	cDim   = "\x1b[2m"
	cBold  = "\x1b[1m"
	cRed   = "\x1b[38;5;203m"
)

var useColor = true

func col(code, s string) string {
	if !useColor {
		return s
	}
	return code + s + cReset
}

func main() {
	if len(os.Args) < 2 {
		os.Exit(relayMain(nil))
	}
	switch os.Args[1] {
	case "ask":
		os.Exit(askMain(os.Args[2:]))
	case "mcp":
		os.Exit(runMCP())
	case "install":
		os.Exit(installMain(os.Args[2:]))
	case "relay":
		os.Exit(relayMain(os.Args[2:]))
	case "version", "--version", "-v":
		fmt.Println("rAInbow-Code (rainbow) 0.1.1")
		os.Exit(0)
	case "help", "-h", "--help":
		usage()
		os.Exit(0)
	default:
		// no known subcommand: treat everything as a relay goal
		os.Exit(relayMain(os.Args[1:]))
	}
}

func isFlag(s string) bool { return strings.HasPrefix(s, "-") && s != "-" }

// ---- relay subcommand -----------------------------------------------------

func relayMain(args []string) int {
	var (
		agentsCSV  = "claude,codex"
		dir        = "."
		rounds     = 12
		mode       = "pair"
		auto       = "full"
		timeoutSec = 900
		agree      = 2
		transcript = ""
		goalFile   = ""
		dryRun     = false
		noColor    = false
		force      = false
		models     []string
		passes     []string
		goalParts  []string
	)

	// value getter: prefers an inline --flag=value, else consumes the next token
	// (but refuses to swallow another flag as a value).
	getVal := func(name, inline string, hasInline bool, i *int) string {
		if hasInline {
			return inline
		}
		if *i+1 >= len(args) || isFlag(args[*i+1]) {
			fmt.Fprintf(os.Stderr, "flag %s needs a value\n", name)
			os.Exit(2)
		}
		*i++
		return args[*i]
	}
	getInt := func(name, inline string, hasInline bool, i *int) int {
		s := getVal(name, inline, hasInline, i)
		var n int
		if _, err := fmt.Sscanf(s, "%d", &n); err != nil {
			fmt.Fprintf(os.Stderr, "flag %s needs an integer, got %q\n", name, s)
			os.Exit(2)
		}
		return n
	}

	for i := 0; i < len(args); i++ {
		a := args[i]
		if a == "--" {
			goalParts = append(goalParts, args[i+1:]...)
			break
		}
		name, inline, hasInline := a, "", false
		if strings.HasPrefix(a, "--") {
			if eq := strings.IndexByte(a, '='); eq >= 0 {
				name, inline, hasInline = a[:eq], a[eq+1:], true
			}
		}
		switch name {
		case "-h", "--help":
			usage()
			return 0
		case "-a", "--agents":
			agentsCSV = getVal(name, inline, hasInline, &i)
		case "-C", "--dir":
			dir = getVal(name, inline, hasInline, &i)
		case "-n", "--rounds":
			rounds = getInt(name, inline, hasInline, &i)
		case "-m", "--mode":
			mode = getVal(name, inline, hasInline, &i)
		case "--auto":
			auto = getVal(name, inline, hasInline, &i)
		case "--safe":
			auto = "safe"
		case "--timeout":
			timeoutSec = getInt(name, inline, hasInline, &i)
		case "--agree":
			agree = getInt(name, inline, hasInline, &i)
		case "--transcript":
			transcript = getVal(name, inline, hasInline, &i)
		case "--goal-file":
			goalFile = getVal(name, inline, hasInline, &i)
		case "--model":
			models = append(models, getVal(name, inline, hasInline, &i))
		case "--pass":
			passes = append(passes, getVal(name, inline, hasInline, &i))
		case "--dry-run":
			dryRun = true
		case "--no-color":
			noColor = true
		case "--force", "-f":
			force = true
		default:
			if isFlag(name) {
				fmt.Fprintf(os.Stderr, "unknown flag: %s (try --help)\n", a)
				return 2
			}
			goalParts = append(goalParts, a)
		}
	}

	if agree < 1 {
		agree = 1
	}

	// color detection
	if noColor || os.Getenv("NO_COLOR") != "" {
		useColor = false
	} else if fi, err := os.Stdout.Stat(); err == nil && (fi.Mode()&os.ModeCharDevice) == 0 {
		useColor = false
	}

	// goal
	goal := strings.TrimSpace(strings.Join(goalParts, " "))
	if goalFile != "" {
		b, err := os.ReadFile(goalFile)
		if err != nil {
			fmt.Fprintf(os.Stderr, "cannot read --goal-file: %v\n", err)
			return 2
		}
		goal = strings.TrimSpace(string(b))
	}
	if goal == "" {
		fmt.Fprintln(os.Stderr, "error: no goal given. Provide it as the trailing argument or via --goal-file.")
		usage()
		return 2
	}

	// working dir
	absDir, err := filepath.Abs(dir)
	if err != nil {
		fmt.Fprintf(os.Stderr, "bad --dir: %v\n", err)
		return 2
	}
	if fi, err := os.Stat(absDir); err != nil || !fi.IsDir() {
		fmt.Fprintf(os.Stderr, "--dir does not exist or is not a directory: %s\n", absDir)
		return 2
	}

	// guard: don't unleash full-autonomy agents in $HOME or / by accident
	if !force && auto == "full" {
		if risky, reason := runner.RiskyDir(absDir); risky {
			fmt.Fprintf(os.Stderr, "refusing to run full-autonomy agents in %s (%s).\n", reason, absDir)
			fmt.Fprintln(os.Stderr, "They can create, modify, or delete files anywhere here — and coding agents balloon on huge trees (node_modules, caches, your other projects). Do one of:")
			fmt.Fprintln(os.Stderr, "  • point at a project:       rainbow -C ~/my-project  \"…\"")
			fmt.Fprintln(os.Stderr, "  • use a fresh scratch dir:  mkdir ~/scratch && rainbow -C ~/scratch  \"…\"")
			fmt.Fprintln(os.Stderr, "  • read-only mode:           add --safe")
			fmt.Fprintln(os.Stderr, "  • override this guard:      add --force")
			return 2
		}
	}

	// roster
	agents, err := buildRoster(agentsCSV, models, passes)
	if err != nil {
		fmt.Fprintln(os.Stderr, "error: "+err.Error())
		return 2
	}

	colorOf := map[*runner.Agent]string{}
	for i, ag := range agents {
		colorOf[ag] = rainbow[i%len(rainbow)]
	}
	team := teamString(agents, colorOf)

	if transcript == "" {
		transcript = filepath.Join(absDir, fmt.Sprintf("rainbow-transcript-%d.md", time.Now().Unix()))
	}

	// banner
	fmt.Println(col(cBold, "🌈 rAInbow-Code"))
	fmt.Printf("   goal   : %s\n", goal)
	fmt.Printf("   team   : %s\n", team)
	fmt.Printf("   mode   : %s   rounds: %d   agree: %d   auto: %s\n", mode, rounds, agree, auto)
	fmt.Printf("   dir    : %s\n", absDir)
	fmt.Printf("   log    : %s\n", transcript)
	if auto == "full" {
		fmt.Println(col(cRed, "   ⚠  FULL AUTONOMY: agents edit files AND run shell commands without asking. Use a repo you can `git reset`."))
	}
	fmt.Println()

	// dry run
	if dryRun {
		first := agents[0]
		rl, dv := runner.RoleFor(mode, 0)
		framed := runner.Frame(first, "", "", goal, plain(agents), rl, dv, true)
		a := first.BuildArgs(framed, auto, absDir, "<tmpfile>", timeoutSec)
		fmt.Println(col(cDim, "dry-run: turn 1 command would be:"))
		fmt.Printf("%s %s\n", runner.KindBin[first.Kind], quoteArgs(a))
		return 0
	}

	// transcript file
	tf, err := os.Create(transcript)
	if err != nil {
		fmt.Fprintf(os.Stderr, "cannot create transcript: %v\n", err)
		return 1
	}
	defer tf.Close()
	fmt.Fprintf(tf, "# rAInbow-Code transcript\n\n- **Goal:** %s\n- **Team:** %s\n- **Mode:** %s | rounds %d | agree %d | auto %s\n- **Dir:** %s\n- **Started:** %s\n\n---\n\n",
		goal, plain(agents), mode, rounds, agree, auto, absDir, time.Now().Format(time.RFC3339))

	// signal handling
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	sigc := make(chan os.Signal, 1)
	signal.Notify(sigc, os.Interrupt, syscall.SIGTERM)
	go func() {
		<-sigc
		fmt.Println("\n" + col(cDim, "interrupt received — killing current turn and stopping…"))
		cancel()
	}()

	// run the relay, printing + logging on each event
	res := runner.Relay(ctx, runner.RelayConfig{
		Goal: goal, Agents: agents, Mode: mode, Auto: auto, Dir: absDir,
		Rounds: rounds, Agree: agree, TimeoutSec: timeoutSec,
		OnEvent: func(e runner.Event) {
			c := rainbow[e.AgentIdx%len(rainbow)]
			switch e.Type {
			case runner.EvTurnStart:
				fmt.Printf("%s %s\n",
					col(c, fmt.Sprintf("▶ turn %d/%d — %s", e.Turn, e.Rounds, e.AgentName)),
					col(cDim, "working…"))
			case runner.EvReply:
				fmt.Printf("%s  %s\n", col(c+cBold, "● "+e.AgentName), col(cDim, e.Reply.Stats))
				fmt.Println(indent(e.Reply.Text, "  "))
				fmt.Println()
				fmt.Fprintf(tf, "## Turn %d — %s\n\n_%s_\n\n%s\n\n---\n\n", e.Turn, e.AgentName, e.Reply.Stats, e.Reply.Text)
				tf.Sync()
			case runner.EvError:
				fmt.Println(col(cRed, "  ✖ "+e.AgentName+" failed: "+e.Reply.Err))
				fmt.Fprintf(tf, "## Turn %d — %s — ERROR\n\n```\n%s\n```\n\n", e.Turn, e.AgentName, e.Reply.Err)
				tf.Sync()
			}
		},
	})

	// summary
	fmt.Println(col(cBold, "─── done ───"))
	switch {
	case res.Converged:
		fmt.Printf("✅ agents reached agreement (%s ×%d) after %d turns.\n", runner.StopToken, agree, res.TurnsRun)
		fmt.Fprintf(tf, "**Result:** converged after %d turns.\n", res.TurnsRun)
	case res.Interrupted:
		fmt.Printf("⏹  interrupted after %d turns.\n", res.TurnsRun)
		fmt.Fprintf(tf, "**Result:** interrupted after %d turns.\n", res.TurnsRun)
	default:
		fmt.Printf("⏱  reached round limit (%d turns). Increase --rounds or re-run to continue.\n", res.TurnsRun)
		fmt.Fprintf(tf, "**Result:** stopped at round limit after %d turns.\n", res.TurnsRun)
	}
	fmt.Printf("📄 transcript: %s\n", transcript)
	return 0
}

// ---- ask subcommand -------------------------------------------------------

func askMain(args []string) int {
	if len(args) == 0 || args[0] == "-h" || args[0] == "--help" {
		fmt.Print(`rainbow ask <kind> "prompt" [flags]  — delegate a single turn to one AI.

  kind: claude | codex | agy | grok
  flags:
    -C, --dir DIR      working directory (default .)
        --auto LEVEL   full | safe (default full)
        --session ID   resume a prior session (claude/codex/grok)
        --continue     continue the most recent session (agy)
        --model M      model override
        --timeout SEC  timeout in seconds (default 600)

The reply is printed to stdout; the resumable session id (if any) is printed to stderr.
`)
		return 0
	}
	kind := strings.ToLower(args[0])
	if !runner.KnownKind(kind) {
		fmt.Fprintf(os.Stderr, "unknown kind %q (want claude|codex|agy|grok)\n", kind)
		return 2
	}
	rest := args[1:]

	dir, auto, session, model := ".", "full", "", ""
	cont := false
	force := false
	timeoutSec := 600
	var promptParts []string
	getV := func(name string, i *int) string {
		if *i+1 >= len(rest) {
			fmt.Fprintf(os.Stderr, "flag %s needs a value\n", name)
			os.Exit(2)
		}
		*i++
		return rest[*i]
	}
	for i := 0; i < len(rest); i++ {
		a := rest[i]
		name, inline, hasInline := a, "", false
		if strings.HasPrefix(a, "--") {
			if eq := strings.IndexByte(a, '='); eq >= 0 {
				name, inline, hasInline = a[:eq], a[eq+1:], true
			}
		}
		val := func() string {
			if hasInline {
				return inline
			}
			return getV(name, &i)
		}
		switch name {
		case "-C", "--dir":
			dir = val()
		case "--auto":
			auto = val()
		case "--safe":
			auto = "safe"
		case "--session":
			session = val()
		case "--continue":
			cont = true
		case "--force", "-f":
			force = true
		case "--model":
			model = val()
		case "--timeout":
			var n int
			fmt.Sscanf(val(), "%d", &n)
			if n > 0 {
				timeoutSec = n
			}
		default:
			if isFlag(name) {
				fmt.Fprintf(os.Stderr, "unknown flag: %s\n", a)
				return 2
			}
			promptParts = append(promptParts, a)
		}
	}
	prompt := strings.TrimSpace(strings.Join(promptParts, " "))
	if prompt == "" {
		fmt.Fprintln(os.Stderr, "error: no prompt given")
		return 2
	}
	absDir, err := filepath.Abs(dir)
	if err != nil {
		fmt.Fprintf(os.Stderr, "bad --dir: %v\n", err)
		return 2
	}
	if !force && auto == "full" {
		if risky, reason := runner.RiskyDir(absDir); risky {
			fmt.Fprintf(os.Stderr, "refusing to run %s with full autonomy in %s (%s).\nPass -C <project-dir>, or --safe for a read-only consult, or --force to override.\n", runner.KindLabel[kind], reason, absDir)
			return 2
		}
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	sigc := make(chan os.Signal, 1)
	signal.Notify(sigc, os.Interrupt, syscall.SIGTERM)
	go func() { <-sigc; cancel() }()

	text, newSession, err := askOnce(ctx, kind, prompt, absDir, session, cont, auto, model, timeoutSec)
	if err != nil {
		fmt.Fprintln(os.Stderr, "error: "+err.Error())
		return 1
	}
	fmt.Println(text)
	if newSession != "" {
		fmt.Fprintf(os.Stderr, "[session: %s]\n", newSession)
	}
	return 0
}

// askOnce runs one headless turn against a single AI and returns its reply plus the
// resumable session id. Shared by the `ask` CLI and the MCP server.
func askOnce(ctx context.Context, kind, prompt, cwd, session string, cont bool, auto, model string, timeoutSec int) (string, string, error) {
	a := runner.NewAgent(kind, runner.KindLabel[kind])
	a.Model = model
	if session != "" {
		a.Session = session
		a.HasRun = true
		a.Preset = false
	} else if cont && kind == "agy" {
		a.HasRun = true
	}
	framed := prompt
	if !a.HasRun {
		framed = "You are being consulted by another AI assistant through a tool bridge. You share this working directory; read/edit files as needed, then answer directly and concretely.\n\n" + prompt
	}
	r := a.Run(ctx, framed, auto, cwd, timeoutSec)
	if !r.OK {
		return "", "", fmt.Errorf("%s", r.Err)
	}
	return r.Text, a.Session, nil
}

// ---- shared helpers -------------------------------------------------------

func buildRoster(agentsCSV string, models, passes []string) ([]*runner.Agent, error) {
	modelByKind := parseKV(models)
	passByKind := map[string][]string{}
	for _, p := range passes {
		if k, v, ok := splitKV(p); ok {
			passByKind[k] = append(passByKind[k], v)
		}
	}
	var agents []*runner.Agent
	kindCount := map[string]int{}
	agyCount := 0
	for _, raw := range strings.Split(agentsCSV, ",") {
		k := strings.TrimSpace(strings.ToLower(raw))
		if k == "" {
			continue
		}
		if !runner.KnownKind(k) {
			return nil, fmt.Errorf("unknown agent kind %q (known: claude, codex, agy, grok)", k)
		}
		if !runner.Available(k) {
			return nil, fmt.Errorf("agent %q needs the %q CLI on your PATH, but it was not found", k, runner.KindBin[k])
		}
		kindCount[k]++
		name := runner.KindLabel[k]
		if kindCount[k] > 1 {
			name = fmt.Sprintf("%s #%d", runner.KindLabel[k], kindCount[k])
		}
		if k == "agy" {
			agyCount++
		}
		ag := runner.NewAgent(k, name)
		if mv, ok := modelByKind[k]; ok {
			ag.Model = mv
		}
		ag.Extra = passByKind[k]
		agents = append(agents, ag)
	}
	if len(agents) < 2 {
		return nil, fmt.Errorf("need at least 2 agents, e.g. --agents claude,codex")
	}
	if agyCount > 1 {
		fmt.Fprintln(os.Stderr, "warning: multiple 'agy' agents share the same --continue resume channel and may cross-talk; prefer at most one agy.")
	}
	return agents, nil
}

func teamString(agents []*runner.Agent, colorOf map[*runner.Agent]string) string {
	parts := make([]string, len(agents))
	for i, a := range agents {
		parts[i] = col(colorOf[a], a.Name)
	}
	return strings.Join(parts, col(cDim, " → "))
}

func plain(agents []*runner.Agent) string {
	parts := make([]string, len(agents))
	for i, a := range agents {
		parts[i] = a.Name
	}
	return strings.Join(parts, " → ")
}

func parseKV(m []string) map[string]string {
	out := map[string]string{}
	for _, s := range m {
		if k, v, ok := splitKV(s); ok {
			out[k] = v
		}
	}
	return out
}

func splitKV(s string) (k, v string, ok bool) {
	i := strings.IndexByte(s, '=')
	if i < 0 {
		return "", "", false
	}
	return strings.TrimSpace(strings.ToLower(s[:i])), s[i+1:], true
}

func indent(s, pad string) string {
	lines := strings.Split(s, "\n")
	for i := range lines {
		lines[i] = pad + lines[i]
	}
	return strings.Join(lines, "\n")
}

func quoteArgs(a []string) string {
	out := make([]string, len(a))
	for i, s := range a {
		if strings.ContainsAny(s, " \t\"'\n") {
			out[i] = "'" + strings.ReplaceAll(s, "'", `'\''`) + "'"
		} else {
			out[i] = s
		}
	}
	return strings.Join(out, " ")
}

func usage() {
	fmt.Print(`🌈 rAInbow-Code — make AI coding CLIs collaborate on one shared project.

USAGE:
  rainbow [relay] [flags] "the goal"   run a multi-agent relay (default)
  rainbow ask <kind> "prompt" [flags]  delegate one turn to a single AI
  rainbow mcp                          run the MCP stdio server
  rainbow install [flags]              wire the MCP server + skill into your clients

RELAY FLAGS:
  -a, --agents LIST   comma list in turn order (default claude,codex)
                      known: claude, codex, agy (Antigravity), grok
  -C, --dir DIR       shared working directory / project (default .)
  -m, --mode MODE     pair | force | review          (default pair)
                        pair   = peers, build + push back
                        force  = adversarial, hunt bugs and force fixes
                        review = agent #1 builds, the rest review hard
  -n, --rounds N      max total turns                 (default 12)
      --agree N       stop after N consecutive sign-offs (default 2)
      --auto LEVEL    full | safe                     (default full)
      --safe          alias for --auto safe
      --timeout SEC   per-turn timeout in seconds      (default 900)
      --model K=M     model override per kind, repeatable (e.g. --model codex=gpt-5)
      --pass K=TOKEN  extra CLI flag/token per kind, repeatable
      --transcript F  markdown transcript path
      --goal-file F   read the goal from a file
  -f, --force       run even in $HOME / filesystem root (guarded by default)
      --dry-run       print the turn-1 command and exit
      --no-color      disable ANSI colors

EXAMPLES:
  rainbow --agents claude,codex --mode force "Fix the failing tests in ./api and prove it"
  rainbow -a claude,codex,grok -m review -C ~/proj "Build a rate limiter with tests"
  rainbow ask codex "Review the diff in ./ and list correctness bugs" -C ~/proj
  rainbow install

With --auto full agents run shell commands without asking — use a directory you can 'git reset'.
`)
}
