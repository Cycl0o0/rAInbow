package main

import (
	"embed"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"rainbow-code/runner"
)

//go:embed all:assets
var assetsFS embed.FS

// installMain wires the rainbow MCP server + Claude skill/subagents + AGENTS guidance
// into whichever clients are installed, so you can drive the other AIs from any of them.
func installMain(args []string) int {
	dryRun := false
	scope := "user"
	for i := 0; i < len(args); i++ {
		switch args[i] {
		case "--dry-run", "-n":
			dryRun = true
		case "--scope", "-s":
			if i+1 < len(args) {
				scope = args[i+1]
				i++
			}
		case "-h", "--help":
			fmt.Print(`rainbow install [--scope user|project] [--dry-run]

Registers the rainbow MCP server in every installed client that supports MCP
(Claude Code, Codex, Grok), installs the Claude Code skill + bridge subagents, and
writes AGENTS.md guidance for Codex/Antigravity. Re-run any time; it is idempotent.
`)
			return 0
		}
	}

	bin, err := os.Executable()
	if err != nil {
		fmt.Fprintln(os.Stderr, "cannot locate the rainbow binary: "+err.Error())
		return 1
	}
	bin, _ = filepath.Abs(bin)
	home, _ := os.UserHomeDir()

	fmt.Println("🌈 rAInbow-Code install")
	fmt.Printf("   binary: %s\n", bin)
	if dryRun {
		fmt.Println("   (dry run — nothing will be changed)")
	}
	fmt.Println()

	step := func(msg string) { fmt.Println("• " + msg) }
	okMsg := func(msg string) { fmt.Println("  ✅ " + msg) }
	skip := func(msg string) { fmt.Println("  – " + msg) }
	warn := func(msg string) { fmt.Println("  ⚠  " + msg) }

	// ---- 1. Register the MCP server in MCP-capable clients ----
	type reg struct {
		kind string
		args []string
	}
	regs := []reg{
		{"claude", []string{"mcp", "add", "-s", scope, "rainbow", "--", bin, "mcp"}},
		{"codex", []string{"mcp", "add", "rainbow", "--", bin, "mcp"}},
		{"grok", []string{"mcp", "add", "-s", scope, "rainbow", "--", bin, "mcp"}},
	}
	for _, r := range regs {
		label := runner.KindLabel[r.kind]
		if !runner.Available(r.kind) {
			skip(label + ": CLI not installed, skipping MCP registration")
			continue
		}
		step(fmt.Sprintf("Register MCP server in %s: %s %s", label, runner.KindBin[r.kind], strings.Join(r.args, " ")))
		if dryRun {
			continue
		}
		out, err := exec.Command(runner.KindBin[r.kind], r.args...).CombinedOutput()
		if err != nil {
			warn(fmt.Sprintf("%s add returned: %s (it may already be registered — check `%s mcp list`)", label, strings.TrimSpace(lastLine(string(out))), runner.KindBin[r.kind]))
		} else {
			okMsg(label + ": MCP server 'rainbow' registered")
		}
	}
	fmt.Println()

	// ---- 2. Claude Code skill + bridge subagents ----
	if runner.Available("claude") {
		claudeDir := filepath.Join(home, ".claude")
		// skill
		step("Install Claude Code skill → ~/.claude/skills/rainbow-code/SKILL.md")
		if !dryRun {
			if err := deployFile("assets/skills/rainbow-code/SKILL.md", filepath.Join(claudeDir, "skills", "rainbow-code", "SKILL.md")); err != nil {
				warn("skill: " + err.Error())
			} else {
				okMsg("skill installed")
			}
		}
		// subagents
		step("Install bridge subagents → ~/.claude/agents/ (@codex, @grok, @antigravity)")
		if !dryRun {
			entries, _ := fs.ReadDir(assetsFS, "assets/agents")
			n := 0
			for _, e := range entries {
				if e.IsDir() {
					continue
				}
				if err := deployFile("assets/agents/"+e.Name(), filepath.Join(claudeDir, "agents", e.Name())); err == nil {
					n++
				}
			}
			okMsg(fmt.Sprintf("%d subagents installed", n))
		}
	} else {
		skip("Claude Code not installed — skipping skill + subagents")
	}
	fmt.Println()

	// ---- 3. AGENTS.md guidance for Codex + Antigravity ----
	snippet, _ := assetsFS.ReadFile("assets/AGENTS.snippet.md")
	if runner.Available("codex") {
		codexAgents := filepath.Join(home, ".codex", "AGENTS.md")
		step("Add collaboration guidance → ~/.codex/AGENTS.md")
		if !dryRun {
			if err := appendSnippet(codexAgents, string(snippet)); err != nil {
				warn("codex AGENTS.md: " + err.Error())
			} else {
				okMsg("codex guidance written (idempotent)")
			}
		}
	}
	// Antigravity has no MCP; leave it a shell-bridge guidance file it (or you) can point to.
	if runner.Available("agy") {
		agyGuide := filepath.Join(home, ".rainbow-code", "ANTIGRAVITY.md")
		step("Write Antigravity shell-bridge guidance → ~/.rainbow-code/ANTIGRAVITY.md")
		if !dryRun {
			if err := writeFile(agyGuide, string(snippet)); err != nil {
				warn("antigravity guide: " + err.Error())
			} else {
				okMsg("guidance written")
				warn("Antigravity can't load MCP servers; add the contents of that file to your Antigravity project's AGENTS.md / rules so it knows it can run `rainbow ask …`.")
			}
		}
	}
	fmt.Println()

	fmt.Println("Done. From inside Claude Code / Codex / Grok you now have tools:")
	fmt.Println("  ask_claude · ask_codex · ask_agy · ask_grok · rainbow_relay · list_ais")
	fmt.Println("Verify with:  claude mcp list   ·   codex mcp list   ·   grok mcp list")
	fmt.Printf("Make sure %s stays on your PATH (that's the command the clients launch).\n", bin)
	return 0
}

// deployFile writes an embedded asset to dst, creating parent dirs.
func deployFile(assetPath, dst string) error {
	b, err := assetsFS.ReadFile(assetPath)
	if err != nil {
		return err
	}
	return writeFile(dst, string(b))
}

func writeFile(dst, content string) error {
	if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
		return err
	}
	return os.WriteFile(dst, []byte(content), 0o644)
}

// appendSnippet appends content to a file once, keyed on the rainbow-code marker so
// re-running install doesn't duplicate it.
func appendSnippet(path, content string) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	existing, _ := os.ReadFile(path)
	if strings.Contains(string(existing), "BEGIN rainbow-code") {
		return nil // already present
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		return err
	}
	defer f.Close()
	prefix := ""
	if len(existing) > 0 && !strings.HasSuffix(string(existing), "\n") {
		prefix = "\n"
	}
	_, err = f.WriteString(prefix + "\n" + content)
	return err
}

func lastLine(s string) string {
	s = strings.TrimSpace(s)
	if s == "" {
		return "(no output)"
	}
	lines := strings.Split(s, "\n")
	return lines[len(lines)-1]
}
