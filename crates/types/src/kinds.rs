use serde::{Deserialize, Serialize};

/// A unit enum with one lowercase name per variant, shared by the CLI, JSON and SQLite.
macro_rules! named_enum {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text.trim().to_ascii_lowercase().as_str() {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

named_enum!(Kind {
    Claude => "claude",
    Codex => "codex",
    Agy => "agy",
    Grok => "grok",
    Opencode => "opencode",
});

impl Kind {
    /// The executable looked up on PATH.
    pub fn bin(self) -> &'static str {
        self.as_str()
    }

    /// The product name shown to people.
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Agy => "Antigravity",
            Self::Grok => "Grok",
            Self::Opencode => "OpenCode",
        }
    }

    /// The model family behind a tool whose own name does not say it, with the
    /// model-name prefixes that belong to that family.
    pub fn family(self) -> Option<(&'static str, &'static [&'static str])> {
        match self {
            Self::Codex => Some(("ChatGPT", &["gpt", "chatgpt", "codex", "o1", "o3", "o4"])),
            Self::Agy => Some(("Gemini", &["gemini"])),
            Self::Claude | Self::Grok | Self::Opencode => None,
        }
    }
}

named_enum!(Auto { Full => "full", Safe => "safe" });

named_enum!(RelayMode { Pair => "pair", Force => "force", Review => "review" });

named_enum!(RunKind {
    Ask => "ask",
    Relay => "relay",
    Team => "team",
    Room => "room",
    Council => "council",
});

named_enum!(RunStatus {
    Queued => "queued",
    Running => "running",
    Succeeded => "succeeded",
    Failed => "failed",
    Cancelled => "cancelled",
    TimedOut => "timed_out",
});

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

named_enum!(TaskStatus {
    Pending => "pending",
    Ready => "ready",
    Running => "running",
    Succeeded => "succeeded",
    Failed => "failed",
    Cancelled => "cancelled",
    Skipped => "skipped",
    TimedOut => "timed_out",
});

impl TaskStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Ready | Self::Running)
    }
}

// How a message is handled in a room: one reply from each addressed member, a
// back-and-forth until enough of them sign off, or a motion the members vote on.
named_enum!(SayMode { Round => "round", Relay => "relay", Council => "council" });

named_enum!(MessageRole { Operator => "operator", Agent => "agent", Notice => "notice" });

named_enum!(ModelSource { Discovered => "discovered", Added => "added", Used => "used" });

// What a room message is within a council, for the ones that are part of one.
named_enum!(Tag {
    Roster => "roster",
    Position => "position",
    Proposal => "proposal",
    Approve => "approve",
    Reject => "reject",
    Abstain => "abstain",
    Ruling => "ruling",
    Work => "work",
    Pass => "pass",
    Fail => "fail",
});

named_enum!(Division {
    Process => "process",
    Strategy => "strategy",
    Research => "research",
    Engineering => "engineering",
    Oversight => "oversight",
});

// A stock council: who sits on it and how long it may deliberate.
named_enum!(CouncilMode {
    Express => "express",
    Standard => "standard",
    Advanced => "advanced",
    Expert => "expert",
    Grand => "grand",
    Adaptive => "adaptive",
});

// How a council came to its decision: by vote, or by the chair when the votes ran out.
named_enum!(Decided { Carried => "carried", Ruled => "ruled" });
