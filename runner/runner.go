// Package runner is the shared engine behind rAInbow-Code: it knows how to invoke
// each supported AI coding CLI headlessly, keep a session across turns, parse its
// reply, and drive a multi-agent relay. Both the `rainbow` CLI and the `rainbow mcp`
// server import it, so there is exactly one battle-tested invocation path.
package runner

import (
	"bufio"
	"bytes"
	"context"
	"crypto/rand"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"time"
	"unicode"
)

// StopToken is the sentinel an agent emits when it believes the goal is complete.
const StopToken = "<<RAINBOW_DONE>>"

// SignalsDone reports whether a reply is a genuine sign-off, not just a mention of the
// token. Agents constantly write the sentinel in prose to WITHHOLD it ("<<RAINBOW_DONE>>
// is not emitted yet", "I don't accept the prior <<RAINBOW_DONE>>"), so a plain substring
// match falsely converges. A real sign-off puts the token at the very end of the message,
// with nothing but whitespace/punctuation after it. We check the text after the LAST
// occurrence: if it contains any letter or digit, the token was used mid-sentence (a
// mention), not as the closing signal.
func SignalsDone(text string) bool {
	i := strings.LastIndex(text, StopToken)
	if i < 0 {
		return false
	}
	for _, r := range text[i+len(StopToken):] {
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			return false
		}
	}
	return true
}

// KindLabel maps an agent kind to its display name.
var KindLabel = map[string]string{
	"claude": "Claude",
	"codex":  "Codex",
	"agy":    "Antigravity",
	"grok":   "Grok",
}

// KindBin maps an agent kind to the binary invoked on PATH.
var KindBin = map[string]string{
	"claude": "claude",
	"codex":  "codex",
	"agy":    "agy",
	"grok":   "grok",
}

// Order is the canonical kind order for listings.
var Order = []string{"claude", "codex", "agy", "grok"}

// KnownKind reports whether k is a supported agent kind.
func KnownKind(k string) bool {
	_, ok := KindLabel[k]
	return ok
}

// RiskyDir reports whether dir is a place you almost never want full-autonomy agents
// scribbling in — your home directory or the filesystem root — with a human-readable
// reason. Used to guard against accidentally running the whole team in $HOME.
func RiskyDir(dir string) (bool, string) {
	abs, err := filepath.Abs(dir)
	if err != nil {
		abs = dir
	}
	clean := filepath.Clean(abs)
	if clean == "/" {
		return true, "the filesystem root"
	}
	if home, err := os.UserHomeDir(); err == nil && home != "" && clean == filepath.Clean(home) {
		return true, "your home directory"
	}
	return false, ""
}

// Available reports whether the CLI for kind k is installed on PATH.
func Available(k string) bool {
	bin, ok := KindBin[k]
	if !ok {
		return false
	}
	_, err := exec.LookPath(bin)
	return err == nil
}

// UUIDv4 returns a random RFC-4122 v4 UUID (no third-party deps).
func UUIDv4() string {
	b := make([]byte, 16)
	if _, err := rand.Read(b); err != nil {
		return "00000000-0000-4000-8000-000000000000"
	}
	b[6] = (b[6] & 0x0f) | 0x40
	b[8] = (b[8] & 0x3f) | 0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:16])
}

// Agent is one participant: a specific CLI plus its rolling session state.
type Agent struct {
	Kind    string
	Name    string   // display name, e.g. "Claude" or "Claude #2"
	Model   string   // optional model override
	Session string   // captured (claude/codex) or preset (grok); empty for agy
	Preset  bool     // grok: session id was preset by us
	HasRun  bool     // has taken at least one turn
	Extra   []string // passthrough flags
}

// NewAgent builds an agent for kind with display name. Grok gets a preset session id.
func NewAgent(kind, name string) *Agent {
	a := &Agent{Kind: kind, Name: name}
	if kind == "grok" {
		a.Session = UUIDv4()
		a.Preset = true
	}
	return a
}

// Reply is the outcome of one turn.
type Reply struct {
	Text  string
	OK    bool
	Err   string
	Stats string
}

// BuildArgs constructs the argv (after the binary) for one invocation.
func (a *Agent) BuildArgs(framed, auto, dir, codexLast string, timeoutSec int) []string {
	switch a.Kind {
	case "claude":
		args := []string{"-p", framed, "--output-format", "json"}
		if a.HasRun && a.Session != "" {
			args = append(args, "--resume", a.Session)
		}
		if a.Model != "" {
			args = append(args, "--model", a.Model)
		}
		if auto == "full" {
			args = append(args, "--dangerously-skip-permissions")
		} else {
			args = append(args, "--permission-mode", "acceptEdits")
		}
		return append(args, a.Extra...)

	case "codex":
		args := []string{"exec"}
		if a.HasRun && a.Session != "" {
			args = append(args, "resume", a.Session)
		}
		args = append(args, framed, "--json")
		if codexLast != "" { // guard: an empty -o value makes codex reject the command
			args = append(args, "-o", codexLast)
		}
		args = append(args, "--skip-git-repo-check")
		if a.Model != "" {
			args = append(args, "-m", a.Model)
		}
		if auto == "full" {
			args = append(args, "--dangerously-bypass-approvals-and-sandbox")
		} else {
			args = append(args, "-c", `sandbox_mode="workspace-write"`, "-c", `approval_policy="never"`)
		}
		return append(args, a.Extra...)

	case "agy":
		args := []string{"-p", framed, "--print-timeout", fmt.Sprintf("%ds", timeoutSec)}
		if a.HasRun {
			args = append(args, "--continue")
		}
		if a.Model != "" {
			args = append(args, "--model", a.Model)
		}
		if auto == "full" {
			args = append(args, "--dangerously-skip-permissions")
		} else {
			args = append(args, "--mode", "accept-edits")
		}
		return append(args, a.Extra...)

	case "grok":
		args := []string{"-p", framed, "--cwd", dir}
		if a.HasRun && a.Session != "" {
			args = append(args, "--resume", a.Session)
		} else if a.Preset && a.Session != "" {
			args = append(args, "--session-id", a.Session)
		}
		if a.Model != "" {
			args = append(args, "--model", a.Model)
		}
		if auto == "full" {
			args = append(args, "--always-approve")
		} else {
			args = append(args, "--permission-mode", "acceptEdits")
		}
		return append(args, a.Extra...)
	}
	return nil
}

// Run executes one turn and returns the reply, updating the agent's session state.
func (a *Agent) Run(ctx context.Context, framed, auto, dir string, timeoutSec int) Reply {
	tctx, cancel := context.WithTimeout(ctx, time.Duration(timeoutSec)*time.Second)
	defer cancel()

	codexLast := ""
	if a.Kind == "codex" {
		if f, err := os.CreateTemp("", "rainbow-codex-*.txt"); err == nil {
			codexLast = f.Name()
			f.Close()
			os.Remove(codexLast) // let codex create it fresh
			defer os.Remove(codexLast)
		}
	}

	args := a.BuildArgs(framed, auto, dir, codexLast, timeoutSec)
	cmd := exec.CommandContext(tctx, KindBin[a.Kind], args...)
	var out, errb bytes.Buffer
	cmd.Stdout = &out
	cmd.Stderr = &errb
	cmd.Stdin = nil // -> /dev/null; prevents codex/agy blocking on stdin
	cmd.Dir = dir
	cmd.Env = os.Environ()

	// Run each CLI in its own process group and, on timeout/cancel, SIGKILL the whole
	// group — otherwise long-lived grandchildren (dev servers, test runners the agent
	// spawns under full autonomy) get reparented to init and leak across turns.
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error {
		if cmd.Process != nil {
			_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
		}
		return nil
	}
	cmd.WaitDelay = 5 * time.Second

	start := time.Now()
	runErr := cmd.Run()
	dur := time.Since(start).Round(time.Second)

	if tctx.Err() == context.DeadlineExceeded {
		return Reply{OK: false, Err: fmt.Sprintf("timed out after %s", dur)}
	}
	if ctx.Err() != nil {
		return Reply{OK: false, Err: "interrupted"}
	}

	stdout := out.String()
	stderrTail := tail(errb.String(), 400)

	switch a.Kind {
	case "claude":
		text, sess, stat, perr, isErr := parseClaude(stdout)
		if sess != "" {
			a.Session = sess
		}
		a.HasRun = true
		if isErr {
			return Reply{OK: false, Err: firstNonEmpty(strings.TrimSpace(text), "claude reported is_error") + errSuffix(runErr, stderrTail)}
		}
		if text == "" {
			return Reply{OK: false, Err: firstNonEmpty(perr, "empty claude reply") + errSuffix(runErr, stderrTail)}
		}
		return Reply{OK: true, Text: text, Stats: stat + fmt.Sprintf(", %s", dur)}

	case "codex":
		text := ""
		if codexLast != "" {
			if b, e := os.ReadFile(codexLast); e == nil {
				text = strings.TrimSpace(string(b))
			}
		}
		tid, msg, stat := parseCodex(stdout)
		if text == "" {
			text = msg
		}
		if tid != "" && a.Session == "" {
			a.Session = tid
		}
		a.HasRun = true
		if text == "" {
			return Reply{OK: false, Err: "empty codex reply" + errSuffix(runErr, stderrTail)}
		}
		return Reply{OK: true, Text: text, Stats: stat + fmt.Sprintf(", %s", dur)}

	default: // agy, grok — plain stdout
		text := strings.TrimSpace(stripANSI(stdout))
		a.HasRun = true
		if text == "" {
			return Reply{OK: false, Err: "empty reply" + errSuffix(runErr, stderrTail)}
		}
		return Reply{OK: true, Text: text, Stats: dur.String()}
	}
}

func errSuffix(runErr error, stderrTail string) string {
	var parts []string
	if runErr != nil {
		parts = append(parts, "exit: "+runErr.Error())
	}
	if stderrTail != "" {
		parts = append(parts, "stderr: "+stderrTail)
	}
	if len(parts) == 0 {
		return ""
	}
	return " (" + strings.Join(parts, " | ") + ")"
}

// ---- output parsers -------------------------------------------------------

type claudeResult struct {
	Result       string  `json:"result"`
	SessionID    string  `json:"session_id"`
	IsError      bool    `json:"is_error"`
	Subtype      string  `json:"subtype"`
	TotalCostUSD float64 `json:"total_cost_usd"`
	Usage        struct {
		InputTokens  int `json:"input_tokens"`
		OutputTokens int `json:"output_tokens"`
	} `json:"usage"`
}

func parseClaude(s string) (text, session, stat, perr string, isErr bool) {
	s = strings.TrimSpace(s)
	var obj claudeResult
	if err := json.Unmarshal([]byte(s), &obj); err != nil {
		lines := strings.Split(s, "\n")
		found := false
		for i := len(lines) - 1; i >= 0; i-- {
			ln := strings.TrimSpace(lines[i])
			if !strings.HasPrefix(ln, "{") {
				continue
			}
			var o2 claudeResult
			if json.Unmarshal([]byte(ln), &o2) == nil && (o2.Result != "" || o2.SessionID != "") {
				obj = o2
				found = true
				break
			}
		}
		if !found {
			return "", "", "", "could not parse claude JSON", false
		}
	}
	stat = fmt.Sprintf("in %d / out %d tok, $%.4f", obj.Usage.InputTokens, obj.Usage.OutputTokens, obj.TotalCostUSD)
	return obj.Result, obj.SessionID, stat, "", obj.IsError
}

func parseCodex(s string) (threadID, lastMsg, stat string) {
	sc := bufio.NewScanner(strings.NewReader(s))
	sc.Buffer(make([]byte, 0, 1<<20), 16<<20)
	var in, outTok int
	for sc.Scan() {
		line := strings.TrimSpace(sc.Text())
		if !strings.HasPrefix(line, "{") {
			continue
		}
		var ev struct {
			Type     string `json:"type"`
			ThreadID string `json:"thread_id"`
			Item     struct {
				Type string `json:"type"`
				Text string `json:"text"`
			} `json:"item"`
			Usage struct {
				InputTokens  int `json:"input_tokens"`
				OutputTokens int `json:"output_tokens"`
			} `json:"usage"`
		}
		if json.Unmarshal([]byte(line), &ev) != nil {
			continue
		}
		switch ev.Type {
		case "thread.started":
			if ev.ThreadID != "" {
				threadID = ev.ThreadID
			}
		case "item.completed":
			if ev.Item.Type == "agent_message" && ev.Item.Text != "" {
				lastMsg = ev.Item.Text
			}
		case "turn.completed":
			in, outTok = ev.Usage.InputTokens, ev.Usage.OutputTokens
		}
	}
	stat = fmt.Sprintf("in %d / out %d tok", in, outTok)
	return
}

// ---- prompt framing -------------------------------------------------------

// RoleFor returns the role line and behavioural directive for a given mode and turn index.
func RoleFor(mode string, idx int) (roleLine, directive string) {
	switch mode {
	case "force":
		return "an adversarial collaborator whose job is to break weak work",
			"Be relentlessly critical: hunt for bugs, edge cases, security holes, race conditions, and unproven assumptions in the previous engineer's work, and FORCE them to be fixed. Also make real forward progress yourself. Concede only when the work is genuinely correct, tested, and complete."
	case "review":
		if idx == 0 {
			return "the lead builder who owns the implementation",
				"You drive the implementation. Fully address every point the reviewers raised, then extend and harden the solution. Show what you changed and why."
		}
		return "a demanding senior reviewer",
			"Review the previous engineer's work like an uncompromising senior: actually run it, find concrete defects, and demand specific fixes plus tests. Do not sign off until it is correct."
	default: // pair
		return "an equal peer engineer",
			"Treat the others as peers: build on their work, but push back hard on anything wrong, missing tests, fragile, or unclear. Improve it — never rubber-stamp."
	}
}

func protocol(self, goal, team, roleLine, directive string) string {
	return fmt.Sprintf(`You are %s, an autonomous AI software engineer working as part of a team IN ONE SHARED WORKING DIRECTORY. Every engineer edits the SAME real files on disk — when a teammate changes code, it is really there: inspect it.

TEAM (turns rotate in this order): %s
YOUR ROLE: %s

GOAL:
%s

PROTOCOL:
- Read the previous engineer's message below and inspect the files they actually changed.
- Do ONE concrete unit of work toward the GOAL: write/modify code, run it, add or run tests.
- %s
- Reply with: (1) files you changed, (2) what you ran and its result, (3) exactly what the next engineer should do, (4) any disagreement — challenge weak or wrong work, do not just agree.
- Be concise and technical. Do NOT restate this protocol.
- SIGN-OFF: only when the GOAL is fully met and you have nothing left to push on, make the LAST line of your message exactly %s with nothing after it. To say you are NOT done, simply leave it out — NEVER write %s anywhere else in your message (not even to refuse or quote it), or you will falsely end the collaboration.`,
		self, team, roleLine, goal, directive, StopToken, StopToken)
}

func shortReminder(self, prev string) string {
	return fmt.Sprintf("[Your turn, %s. Inspect %s's latest changes on disk, advance the GOAL, and challenge anything questionable. Remember: end with %s only when the GOAL is truly complete.]",
		self, prev, StopToken)
}

// Frame builds the prompt for one turn: full protocol on an agent's first turn, a short
// reminder afterward (its own session already carries the rest).
func Frame(a *Agent, prevName, prevText, goal, team, roleLine, directive string, seed bool) string {
	if !a.HasRun {
		p := protocol(a.Name, goal, team, roleLine, directive)
		if seed {
			return p + "\n\nThis is the very START of the collaboration. Make a short plan, then take the FIRST concrete step toward the GOAL, and hand off to the next engineer."
		}
		return p + fmt.Sprintf("\n\nThe previous engineer, %s, has already started and just said:\n\"\"\"\n%s\n\"\"\"\n\nRead it, inspect their changes on disk, then take your turn.", prevName, clamp(prevText, 120000))
	}
	return shortReminder(a.Name, prevName) + fmt.Sprintf("\n\n%s says:\n\"\"\"\n%s\n\"\"\"\n", prevName, clamp(prevText, 120000))
}

// ---- relay loop -----------------------------------------------------------

// EventType classifies a relay event delivered to RelayConfig.OnEvent.
type EventType string

const (
	EvTurnStart EventType = "turn_start"
	EvReply     EventType = "reply"
	EvError     EventType = "error"
	EvDone      EventType = "done"
)

// Event is a single relay progress event.
type Event struct {
	Type        EventType
	Turn        int
	Rounds      int
	AgentIdx    int
	AgentName   string
	Reply       Reply
	Team        string
	Converged   bool
	Interrupted bool
	LimitHit    bool
	TurnsRun    int
}

// RelayConfig configures a multi-agent relay run.
type RelayConfig struct {
	Goal       string
	Agents     []*Agent
	Mode       string
	Auto       string
	Dir        string
	Rounds     int
	Agree      int
	TimeoutSec int
	OnEvent    func(Event)
}

// RelayResult summarizes how a relay ended.
type RelayResult struct {
	Converged   bool
	Interrupted bool
	LimitHit    bool
	TurnsRun    int
}

// Relay drives the turn-taking loop until convergence, round limit, interrupt, or error.
func Relay(ctx context.Context, cfg RelayConfig) RelayResult {
	if cfg.Agree < 1 {
		cfg.Agree = 1
	}
	if cfg.TimeoutSec < 1 {
		cfg.TimeoutSec = 900
	}
	emit := func(e Event) {
		if cfg.OnEvent != nil {
			cfg.OnEvent(e)
		}
	}

	names := make([]string, len(cfg.Agents))
	for i, a := range cfg.Agents {
		names[i] = a.Name
	}
	team := strings.Join(names, " → ")

	n := len(cfg.Agents)
	lastText, lastName := "", ""
	consecutiveDone := 0
	res := RelayResult{}

	for t := 1; t <= cfg.Rounds; t++ {
		if ctx.Err() != nil {
			res.Interrupted = true
			break
		}
		cur := cfg.Agents[(t-1)%n]
		roleLine, directive := RoleFor(cfg.Mode, (t-1)%n)
		seed := t == 1
		framed := Frame(cur, lastName, lastText, cfg.Goal, team, roleLine, directive, seed)

		emit(Event{Type: EvTurnStart, Turn: t, Rounds: cfg.Rounds, AgentIdx: (t - 1) % n, AgentName: cur.Name, Team: team})

		r := cur.Run(ctx, framed, cfg.Auto, cfg.Dir, cfg.TimeoutSec)
		res.TurnsRun++

		if !r.OK {
			emit(Event{Type: EvError, Turn: t, Rounds: cfg.Rounds, AgentIdx: (t - 1) % n, AgentName: cur.Name, Reply: r})
			break
		}
		emit(Event{Type: EvReply, Turn: t, Rounds: cfg.Rounds, AgentIdx: (t - 1) % n, AgentName: cur.Name, Reply: r})

		lastText, lastName = r.Text, cur.Name
		if SignalsDone(r.Text) {
			consecutiveDone++
		} else {
			consecutiveDone = 0
		}
		if consecutiveDone >= cfg.Agree {
			res.Converged = true
			break
		}
	}

	if ctx.Err() != nil {
		res.Interrupted = true
	}
	res.LimitHit = !res.Converged && !res.Interrupted
	emit(Event{Type: EvDone, Rounds: cfg.Rounds, Converged: res.Converged, Interrupted: res.Interrupted, LimitHit: res.LimitHit, TurnsRun: res.TurnsRun, Team: team})
	return res
}

// ---- small helpers --------------------------------------------------------

func clamp(s string, n int) string {
	if len(s) <= n {
		return s
	}
	return s[:n] + "\n…[truncated]"
}

func tail(s string, n int) string {
	s = strings.TrimSpace(stripANSI(s))
	s = strings.ReplaceAll(s, "\n", " ")
	if len(s) > n {
		s = "…" + s[len(s)-n:]
	}
	return s
}

func firstNonEmpty(a, b string) string {
	if a != "" {
		return a
	}
	return b
}

func stripANSI(s string) string {
	var b strings.Builder
	i := 0
	for i < len(s) {
		if s[i] == 0x1b {
			j := i + 1
			for j < len(s) && !((s[j] >= 'a' && s[j] <= 'z') || (s[j] >= 'A' && s[j] <= 'Z')) {
				j++
			}
			i = j + 1
			continue
		}
		b.WriteByte(s[i])
		i++
	}
	return b.String()
}
