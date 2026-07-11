package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"rainbow-code/runner"
)

// A minimal, dependency-free MCP stdio server (JSON-RPC 2.0, newline-delimited).
// It exposes each installed AI CLI as a tool so that, from inside one client
// (Claude Code, Codex, Grok, …), you can consult or delegate to the others — and
// a rainbow_relay tool that runs the whole multi-agent collaboration as one call.

type rpcRequest struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id,omitempty"`
	Method  string          `json:"method"`
	Params  json.RawMessage `json:"params,omitempty"`
}

type rpcResponse struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id"`
	Result  interface{}     `json:"result,omitempty"`
	Error   *rpcError       `json:"error,omitempty"`
}

type rpcError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
}

func runMCP() int {
	reader := bufio.NewReaderSize(os.Stdin, 1<<20)
	writer := bufio.NewWriter(os.Stdout)
	ctx := context.Background()

	send := func(resp rpcResponse) {
		resp.JSONRPC = "2.0"
		b, err := json.Marshal(resp)
		if err != nil {
			return
		}
		writer.Write(b)
		writer.WriteByte('\n')
		writer.Flush()
	}

	for {
		line, err := reader.ReadBytes('\n')
		if len(bytes.TrimSpace(line)) > 0 {
			var req rpcRequest
			if json.Unmarshal(line, &req) == nil && req.Method != "" {
				handleRPC(ctx, req, send)
			}
		}
		if err != nil {
			break // EOF / closed stdin
		}
	}
	return 0
}

func isNotification(id json.RawMessage) bool {
	return len(id) == 0 || string(id) == "null"
}

func ok(id json.RawMessage, result interface{}) rpcResponse {
	return rpcResponse{ID: id, Result: result}
}
func fail(id json.RawMessage, code int, msg string) rpcResponse {
	return rpcResponse{ID: id, Error: &rpcError{Code: code, Message: msg}}
}

func handleRPC(ctx context.Context, req rpcRequest, send func(rpcResponse)) {
	notif := isNotification(req.ID)
	switch req.Method {
	case "initialize":
		var p struct {
			ProtocolVersion string `json:"protocolVersion"`
		}
		json.Unmarshal(req.Params, &p)
		pv := p.ProtocolVersion
		if pv == "" {
			pv = "2025-06-18"
		}
		if !notif {
			send(ok(req.ID, map[string]interface{}{
				"protocolVersion": pv,
				"capabilities":    map[string]interface{}{"tools": map[string]interface{}{}},
				"serverInfo":      map[string]interface{}{"name": "rainbow-code", "version": "0.1.1"},
			}))
		}
	case "notifications/initialized", "notifications/cancelled", "initialized":
		// notifications: no response
	case "ping":
		if !notif {
			send(ok(req.ID, map[string]interface{}{}))
		}
	case "tools/list":
		if !notif {
			send(ok(req.ID, map[string]interface{}{"tools": toolDefs()}))
		}
	case "tools/call":
		var call struct {
			Name      string          `json:"name"`
			Arguments json.RawMessage `json:"arguments"`
		}
		json.Unmarshal(req.Params, &call)
		text, isErr := dispatchTool(ctx, call.Name, call.Arguments)
		if !notif {
			send(ok(req.ID, map[string]interface{}{
				"content": []map[string]interface{}{{"type": "text", "text": text}},
				"isError": isErr,
			}))
		}
	default:
		if !notif {
			send(fail(req.ID, -32601, "method not found: "+req.Method))
		}
	}
}

// ---- tool definitions -----------------------------------------------------

func askSchema(kind string) map[string]interface{} {
	return map[string]interface{}{
		"type": "object",
		"properties": map[string]interface{}{
			"prompt":   map[string]interface{}{"type": "string", "description": "What to ask " + runner.KindLabel[kind] + " to do."},
			"cwd":      map[string]interface{}{"type": "string", "description": "Working directory it operates in (default: server's directory)."},
			"session":  map[string]interface{}{"type": "string", "description": "Resume a prior session id returned by an earlier call (claude/codex/grok), to continue the same conversation."},
			"continue": map[string]interface{}{"type": "boolean", "description": "Antigravity only: continue its most recent session."},
			"auto":     map[string]interface{}{"type": "string", "enum": []string{"full", "safe"}, "description": "full = may run shell commands (default); safe = sandboxed edits."},
			"model":    map[string]interface{}{"type": "string", "description": "Optional model override."},
			"timeout":  map[string]interface{}{"type": "integer", "description": "Timeout in seconds (default 600)."},
		},
		"required": []string{"prompt"},
	}
}

func toolDefs() []map[string]interface{} {
	var tools []map[string]interface{}
	for _, k := range runner.Order {
		if !runner.Available(k) {
			continue // only advertise AIs that are actually installed
		}
		label := runner.KindLabel[k]
		tools = append(tools, map[string]interface{}{
			"name":        "ask_" + k,
			"description": fmt.Sprintf("Delegate a task to %s (a separate AI coding agent) and get its answer. It works in the shared directory, can read/edit files and run its own tools, and returns a session id you can pass back as `session` to continue the conversation. Use this to get a second model's implementation, review, or opinion.", label),
			"inputSchema": askSchema(k),
		})
	}
	// rainbow_relay
	tools = append(tools, map[string]interface{}{
		"name":        "rainbow_relay",
		"description": "Run a full multi-agent collaboration: two or more AI coding agents take turns in one shared directory, keep their own memory, see each other's file edits, and challenge each other until the goal is met. Returns the full turn-by-turn transcript. Use for hard tasks worth throwing multiple models at.",
		"inputSchema": map[string]interface{}{
			"type": "object",
			"properties": map[string]interface{}{
				"goal":    map[string]interface{}{"type": "string", "description": "The task the agents collaborate on."},
				"agents":  map[string]interface{}{"type": "array", "items": map[string]interface{}{"type": "string", "enum": runner.Order}, "description": "Agents in turn order (default [\"claude\",\"codex\"])."},
				"mode":    map[string]interface{}{"type": "string", "enum": []string{"pair", "force", "review"}, "description": "pair=peers, force=adversarial bug-hunt, review=first builds/rest review (default pair)."},
				"rounds":  map[string]interface{}{"type": "integer", "description": "Max total turns (default 8)."},
				"agree":   map[string]interface{}{"type": "integer", "description": "Stop after N consecutive sign-offs (default 2)."},
				"cwd":     map[string]interface{}{"type": "string", "description": "Shared working directory (default: server's directory)."},
				"auto":    map[string]interface{}{"type": "string", "enum": []string{"full", "safe"}, "description": "full (default) or safe."},
				"timeout": map[string]interface{}{"type": "integer", "description": "Per-turn timeout in seconds (default 900)."},
			},
			"required": []string{"goal"},
		},
	})
	// list_ais
	tools = append(tools, map[string]interface{}{
		"name":        "list_ais",
		"description": "List which AI coding CLIs (claude, codex, agy, grok) are installed and available to delegate to.",
		"inputSchema": map[string]interface{}{"type": "object", "properties": map[string]interface{}{}},
	})
	return tools
}

// ---- tool dispatch --------------------------------------------------------

func dispatchTool(ctx context.Context, name string, rawArgs json.RawMessage) (string, bool) {
	switch {
	case strings.HasPrefix(name, "ask_"):
		kind := strings.TrimPrefix(name, "ask_")
		if !runner.KnownKind(kind) {
			return "unknown AI: " + kind, true
		}
		var a struct {
			Prompt   string `json:"prompt"`
			Cwd      string `json:"cwd"`
			Session  string `json:"session"`
			Continue bool   `json:"continue"`
			Auto     string `json:"auto"`
			Model    string `json:"model"`
			Timeout  int    `json:"timeout"`
		}
		json.Unmarshal(rawArgs, &a)
		if strings.TrimSpace(a.Prompt) == "" {
			return "error: `prompt` is required", true
		}
		cwd := absOr(a.Cwd)
		auto := a.Auto
		if auto == "" {
			auto = "full"
		}
		timeout := a.Timeout
		if timeout <= 0 {
			timeout = 600
		}
		if auto == "full" {
			if risky, reason := runner.RiskyDir(cwd); risky {
				return fmt.Sprintf("Refusing to run %s with full autonomy in %s (%s). Pass a specific `cwd` (a project directory), or set `auto`:\"safe\" for a read-only consult.", runner.KindLabel[kind], reason, cwd), true
			}
		}
		text, session, err := askOnce(ctx, kind, a.Prompt, cwd, a.Session, a.Continue, auto, a.Model, timeout)
		if err != nil {
			return fmt.Sprintf("%s failed: %s", runner.KindLabel[kind], err.Error()), true
		}
		if session != "" {
			text += fmt.Sprintf("\n\n---\n_(to continue this conversation with %s, call ask_%s again with session=\"%s\")_", runner.KindLabel[kind], kind, session)
		}
		return text, false

	case name == "rainbow_relay":
		return runRelayTool(ctx, rawArgs)

	case name == "list_ais":
		var lines []string
		for _, k := range runner.Order {
			status := "not installed"
			if runner.Available(k) {
				status = "available"
			}
			lines = append(lines, fmt.Sprintf("- %s (`%s`): %s", runner.KindLabel[k], k, status))
		}
		return "Installed AI coding agents:\n" + strings.Join(lines, "\n"), false
	}
	return "unknown tool: " + name, true
}

func runRelayTool(ctx context.Context, rawArgs json.RawMessage) (string, bool) {
	var a struct {
		Goal    string   `json:"goal"`
		Agents  []string `json:"agents"`
		Mode    string   `json:"mode"`
		Rounds  int      `json:"rounds"`
		Agree   int      `json:"agree"`
		Cwd     string   `json:"cwd"`
		Auto    string   `json:"auto"`
		Timeout int      `json:"timeout"`
	}
	json.Unmarshal(rawArgs, &a)
	if strings.TrimSpace(a.Goal) == "" {
		return "error: `goal` is required", true
	}
	if len(a.Agents) == 0 {
		a.Agents = []string{"claude", "codex"}
	}
	if a.Mode == "" {
		a.Mode = "pair"
	}
	if a.Rounds <= 0 {
		a.Rounds = 8
	}
	if a.Agree <= 0 {
		a.Agree = 2
	}
	if a.Auto == "" {
		a.Auto = "full"
	}
	if a.Timeout <= 0 {
		a.Timeout = 900
	}
	agents, err := buildRoster(strings.Join(a.Agents, ","), nil, nil)
	if err != nil {
		return "error: " + err.Error(), true
	}
	cwd := absOr(a.Cwd)
	if a.Auto == "full" {
		if risky, reason := runner.RiskyDir(cwd); risky {
			return fmt.Sprintf("Refusing to run a full-autonomy relay in %s (%s). Pass a specific `cwd` (a project directory), or set `auto`:\"safe\".", reason, cwd), true
		}
	}

	var b strings.Builder
	fmt.Fprintf(&b, "# rainbow_relay transcript\n\n- goal: %s\n- team: %s\n- mode: %s | rounds %d | agree %d | auto %s\n- dir: %s\n\n", a.Goal, plain(agents), a.Mode, a.Rounds, a.Agree, a.Auto, cwd)

	res := runner.Relay(ctx, runner.RelayConfig{
		Goal: a.Goal, Agents: agents, Mode: a.Mode, Auto: a.Auto, Dir: cwd,
		Rounds: a.Rounds, Agree: a.Agree, TimeoutSec: a.Timeout,
		OnEvent: func(e runner.Event) {
			switch e.Type {
			case runner.EvReply:
				fmt.Fprintf(&b, "## Turn %d — %s\n_%s_\n\n%s\n\n", e.Turn, e.AgentName, e.Reply.Stats, e.Reply.Text)
			case runner.EvError:
				fmt.Fprintf(&b, "## Turn %d — %s — ERROR\n%s\n\n", e.Turn, e.AgentName, e.Reply.Err)
			}
		},
	})

	switch {
	case res.Converged:
		fmt.Fprintf(&b, "**Result:** converged after %d turns.\n", res.TurnsRun)
	case res.Interrupted:
		fmt.Fprintf(&b, "**Result:** interrupted after %d turns.\n", res.TurnsRun)
	default:
		fmt.Fprintf(&b, "**Result:** stopped at round limit after %d turns.\n", res.TurnsRun)
	}
	return b.String(), false
}

func absOr(p string) string {
	if strings.TrimSpace(p) == "" {
		p = "."
	}
	if abs, err := filepath.Abs(p); err == nil {
		return abs
	}
	return p
}
