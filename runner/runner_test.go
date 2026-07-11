package runner

import "testing"

func TestSignalsDone(t *testing.T) {
	cases := []struct {
		name string
		text string
		want bool
	}{
		// genuine sign-offs — token is the last thing in the message
		{"bare at end", "Done.\n\n<<RAINBOW_DONE>>", true},
		{"trailing newline", "all good\n<<RAINBOW_DONE>>\n", true},
		{"trailing period", "Complete. <<RAINBOW_DONE>>.", true},
		{"wrapped in backticks", "ok\n\n`<<RAINBOW_DONE>>`", true},
		{"bolded", "**<<RAINBOW_DONE>>**", true},
		{"trailing emoji", "shipping it <<RAINBOW_DONE>> ✅", true},

		// mentions / withholdings from the real transcript — must NOT count
		{"explicitly not emitted", "GOAL is functionally met, but I'm holding the token.\n\n<<RAINBOW_DONE>> is **not** emitted yet.", false},
		{"refusing prior", "I do not accept the prior `<<RAINBOW_DONE>>` — a shipped ARG that prints its own answer isn't done.", false},
		{"withholding inline", "<<RAINBOW_DONE>> — withholding this token; goal not met (pages missing, chain breaks after gate 1).", false},
		{"no token", "nothing to see here, still working", false},
		{"quoting the token", "Reminder: end with <<RAINBOW_DONE>> only when finished. I'm not finished.", false},
	}
	for _, c := range cases {
		if got := SignalsDone(c.text); got != c.want {
			t.Errorf("%s: SignalsDone()=%v, want %v", c.name, got, c.want)
		}
	}
}

func TestRiskyDir(t *testing.T) {
	if risky, _ := RiskyDir("/"); !risky {
		t.Error("filesystem root should be risky")
	}
	if risky, _ := RiskyDir("/tmp/some/project"); risky {
		t.Error("a normal project dir should not be risky")
	}
}
