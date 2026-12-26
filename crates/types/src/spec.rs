use std::collections::HashMap;

use serde::{Deserialize, Deserializer};

use crate::{AgentPref, Error, Kind, ModelRow, Result, role_name};

/// Written in place of a model name to leave a CLI on its own default.
pub const DEFAULT_MODEL: &str = "default";
const MAX_MODEL: usize = 128;
const MAX_NAME: usize = 40;
const RESERVED_NAMES: &[&str] = &["you", "all", "everyone", "operator"];

/// A model name is passed to a CLI as one argument. It must not look like a flag.
pub fn validate_model(model: &str) -> Result<()> {
    let valid = !model.is_empty()
        && model.len() <= MAX_MODEL
        && model.starts_with(|c: char| c.is_ascii_alphanumeric())
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/@[]+#-".contains(c));
    if valid {
        Ok(())
    } else {
        Err(Error::BadModel(model.chars().take(MAX_MODEL).collect()))
    }
}

/// Names of rooms and of the agents in them. They are typed after `@` and in `--to`.
pub fn validate_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
        && !RESERVED_NAMES.contains(&name.to_ascii_lowercase().as_str());
    if valid {
        Ok(())
    } else {
        Err(Error::BadName(name.chars().take(MAX_NAME).collect()))
    }
}

/// `[NAME:]KIND[=MODEL]`, for example `codex`, `claude=opus` or `reviewer:claude=sonnet`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSpec {
    pub name: Option<String>,
    pub kind: Kind,
    pub model: Option<String>,
    /// The role the agent speaks as. The text form has no place for one.
    pub role: Option<String>,
}

impl AgentSpec {
    pub fn of(kind: Kind) -> Self {
        Self {
            name: None,
            kind,
            model: None,
            role: None,
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let (head, model) = match text.split_once('=') {
            Some((head, model)) => (head, Some(model)),
            None => (text, None),
        };
        let (name, kind) = match head.split_once(':') {
            Some((name, kind)) => (Some(name), kind),
            None => (None, head),
        };
        Self::build(name, kind, model)
    }

    fn build(name: Option<&str>, kind: &str, model: Option<&str>) -> Result<Self> {
        let kind = Kind::parse(kind).ok_or_else(|| Error::UnknownKind(kind.trim().to_owned()))?;
        if let Some(name) = name {
            validate_name(name)?;
        }
        if let Some(model) = model {
            validate_model(model)?;
        }
        Ok(Self {
            name: name.map(str::to_owned),
            kind,
            model: model.map(str::to_owned),
            role: None,
        })
    }
}

impl<'de> Deserialize<'de> for AgentSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Text(String),
            Fields(Fields),
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            kind: String,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            role: Option<String>,
        }
        match Raw::deserialize(deserializer)? {
            Raw::Text(text) => Self::parse(&text),
            Raw::Fields(f) => {
                Self::build(f.name.as_deref(), &f.kind, f.model.as_deref()).map(|spec| Self {
                    role: f.role.filter(|role| !role.trim().is_empty()),
                    ..spec
                })
            }
        }
        .map_err(serde::de::Error::custom)
    }
}

/// Give every agent of a roster a distinct name: its own, else its role, else the
/// product name. Roles and products are numbered from their second holder
/// (`critic`, `critic-2`; `Codex`, `Codex-2`).
pub fn roster_names(specs: &[AgentSpec]) -> Result<Vec<String>> {
    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut names: Vec<String> = Vec::with_capacity(specs.len());
    for spec in specs {
        let name = match &spec.name {
            Some(name) => name.clone(),
            None => {
                let base = match &spec.role {
                    Some(role) => role_name(role),
                    None => spec.kind.label().to_owned(),
                };
                let n = counts.entry(base.to_ascii_lowercase()).or_insert(0);
                *n += 1;
                let name = match *n {
                    1 => base,
                    n => format!("{base}-{n}"),
                };
                validate_name(&name)?;
                name
            }
        };
        if names.iter().any(|other| other.eq_ignore_ascii_case(&name)) {
            return Err(Error::Exists(format!("Agent name {name}")));
        }
        names.push(name);
    }
    Ok(names)
}

/// Model names a CLI documents but cannot list itself.
pub fn builtin_models(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Claude => &[
            "opus",
            "sonnet",
            "haiku",
            "fable",
            "best",
            "opusplan",
            "opus[1m]",
            "sonnet[1m]",
        ],
        _ => &[],
    }
}

/// Turn a model name into something readable: `claude-opus-5-5` becomes `Claude Opus 5.5`,
/// `gpt-6.2-sol` becomes `GPT-6.2 Sol`. `provider/model` selectors are kept as written.
pub fn model_title(model: &str) -> String {
    let model = model.trim();
    if model.contains('/') {
        return model.to_owned();
    }
    let (base, suffix) = match model.find('[') {
        Some(i) => model.split_at(i),
        None => (model, ""),
    };
    let mut tokens: Vec<&str> = base
        .split(['-', '_', ' ', '@'])
        .filter(|t| !t.is_empty())
        .collect();
    let digits = |t: &str, n: usize| t.len() == n && t.bytes().all(|b| b.is_ascii_digit());
    // A release date at the end says nothing about which model it is.
    match tokens.as_slice() {
        [.., y, m, d] if digits(y, 4) && digits(m, 2) && digits(d, 2) && tokens.len() > 3 => {
            tokens.truncate(tokens.len() - 3);
        }
        [.., date] if digits(date, 8) && tokens.len() > 1 => {
            tokens.pop();
        }
        _ => {}
    }
    let short_number =
        |t: &str| (1..=2).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit());
    let numeric_free = |t: &str| !t.bytes().any(|b| b.is_ascii_digit());
    let mut words: Vec<String> = Vec::new();
    let mut previous_numeric = false;
    for token in tokens {
        let numeric = short_number(token);
        if numeric && previous_numeric {
            let last = words.last_mut().expect("a number precedes this one");
            last.push('.');
            last.push_str(token);
            continue;
        }
        previous_numeric = numeric;
        let starts_with_digit = token.starts_with(|c: char| c.is_ascii_digit());
        if starts_with_digit && words.last().is_some_and(|w| w == "GPT") {
            let last = words.last_mut().expect("checked above");
            last.push('-');
            last.push_str(token);
            continue;
        }
        let lower = token.to_ascii_lowercase();
        words.push(if matches!(lower.as_str(), "gpt" | "oss") {
            lower.to_ascii_uppercase()
        } else if starts_with_digit || (token.len() <= 2 && !numeric_free(token)) {
            // Version numbers and short codes such as `o3` are written as they are.
            token.to_owned()
        } else {
            let mut chars = token.chars();
            let first = chars.next().expect("tokens are not empty");
            first.to_ascii_uppercase().to_string() + chars.as_str()
        });
    }
    let mut title = words.join(" ");
    if !suffix.is_empty() {
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(suffix);
    }
    if title.is_empty() {
        model.to_owned()
    } else {
        title
    }
}

fn starts_with_word(text: &str, word: &str) -> bool {
    text.get(..word.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(word))
        && !text[word.len()..].starts_with(|c: char| c.is_ascii_alphanumeric())
}

/// The name an agent goes by wherever it is shown, with the model in parentheses:
/// `Claude (Opus 5.5)`, `Codex (ChatGPT, GPT-6.2 Sol)`, `Antigravity (Gemini 4 Neon)`,
/// `OpenCode (anthropic/claude-sonnet-5-5)`. `display` is the CLI's own name for the model.
pub fn agent_title(kind: Kind, model: Option<&str>, display: Option<&str>) -> String {
    let label = kind.label();
    let family = kind.family();
    let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else {
        return match family {
            Some((family, _)) => format!("{label} ({family}, default model)"),
            None => format!("{label} (default model)"),
        };
    };
    let mut title = match display.map(str::trim).filter(|d| !d.is_empty()) {
        Some(display) => display.replace(['(', ')'], ""),
        None => model_title(model),
    };
    // "Claude (Claude Opus 5.5)" says the same thing twice.
    if starts_with_word(&title, label) {
        let rest = title[label.len()..].trim_start();
        if !rest.is_empty() {
            title = rest.to_owned();
        }
    }
    if let Some((family, prefixes)) = family {
        let lower = model.to_ascii_lowercase();
        if prefixes.iter().any(|p| lower.starts_with(p)) && !starts_with_word(&title, family) {
            return format!("{label} ({family}, {title})");
        }
    }
    format!("{label} ({title})")
}

/// What is known about models: the default chosen for each CLI and the models seen so far.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    prefs: HashMap<Kind, AgentPref>,
    models: Vec<ModelRow>,
}

impl Catalog {
    pub fn new(prefs: impl IntoIterator<Item = (Kind, AgentPref)>, models: Vec<ModelRow>) -> Self {
        Self {
            prefs: prefs.into_iter().collect(),
            models,
        }
    }

    pub fn pref(&self, kind: Kind) -> AgentPref {
        self.prefs.get(&kind).cloned().unwrap_or_default()
    }

    pub fn models(&self, kind: Kind) -> impl Iterator<Item = &ModelRow> {
        self.models.iter().filter(move |row| row.kind == kind)
    }

    /// The model to pass for a request: the one asked for, else the default chosen for
    /// this CLI. `default` and no choice at all both leave the CLI on its own default.
    pub fn choose(&self, kind: Kind, asked: Option<&str>) -> Option<String> {
        match asked {
            Some(DEFAULT_MODEL) => None,
            Some(model) => Some(model.to_owned()),
            None => self
                .prefs
                .get(&kind)
                .and_then(|pref| pref.default_model.clone()),
        }
    }

    /// The title of an agent for a request that names no model.
    pub fn default_title(&self, kind: Kind) -> String {
        self.title(kind, self.choose(kind, None).as_deref())
    }

    /// The title of an agent once a turn is over: the model the CLI reported, when it
    /// reported one, tells more than the name that was passed.
    pub fn title_after(&self, kind: Kind, model: Option<&str>, used: Option<&str>) -> String {
        match used {
            Some(used) => agent_title(kind, Some(used), None),
            None => self.title(kind, model),
        }
    }

    /// `agent_title` for a model as passed to the CLI (`None`: the CLI default).
    pub fn title(&self, kind: Kind, model: Option<&str>) -> String {
        match model.filter(|m| *m != DEFAULT_MODEL) {
            Some(model) => {
                let row = self.models(kind).find(|row| row.model == model);
                let resolved = row.and_then(|row| row.resolved.as_deref());
                let display = row.and_then(|row| row.label.as_deref());
                agent_title(kind, Some(resolved.unwrap_or(model)), display)
            }
            None => {
                let observed = self
                    .prefs
                    .get(&kind)
                    .and_then(|pref| pref.observed_default.as_deref());
                agent_title(kind, observed, None)
            }
        }
    }
}
