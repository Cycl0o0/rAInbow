use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;

use crate::{
    Auto, Error, Kind, Result, TEAM_SCHEMA, clamp_parallelism, validate_model, validate_pass,
};

/// A team file: tasks for agents and the order they depend on each other.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamFile {
    pub schema: u32,
    pub goal: String,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub auto: Option<Auto>,
    #[serde(default)]
    pub parallelism: Option<u8>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
    /// Give each task the replies of the tasks it depends on.
    #[serde(default)]
    pub handoff: bool,
    /// The model for every task of a kind that names none itself.
    #[serde(default)]
    pub models: BTreeMap<Kind, String>,
    #[serde(default)]
    pub task: Vec<TeamTask>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamTask {
    pub id: String,
    pub kind: Kind,
    pub prompt: String,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub pass: Vec<String>,
    #[serde(default)]
    pub worktree: bool,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
}

impl TeamFile {
    /// The model a task asks for: its own, else the team's choice for its kind.
    pub fn model_for<'a>(&'a self, task: &'a TeamTask) -> Option<&'a str> {
        task.model
            .as_deref()
            .or_else(|| self.models.get(&task.kind).map(String::as_str))
    }

    /// Tasks grouped by how many dependency steps precede them. Tasks of one stage
    /// can run side by side.
    pub fn stages(&self) -> Vec<Vec<&TeamTask>> {
        fn depth<'a>(
            id: &'a str,
            by_id: &HashMap<&'a str, &'a TeamTask>,
            memo: &mut HashMap<&'a str, usize>,
        ) -> usize {
            if let Some(known) = memo.get(id) {
                return *known;
            }
            let value = by_id[id]
                .depends
                .iter()
                .map(|dep| depth(dep, by_id, memo) + 1)
                .max()
                .unwrap_or(0);
            memo.insert(id, value);
            value
        }
        let by_id: HashMap<&str, &TeamTask> =
            self.task.iter().map(|t| (t.id.as_str(), t)).collect();
        let mut memo = HashMap::new();
        let mut stages: Vec<Vec<&TeamTask>> = Vec::new();
        for task in &self.task {
            let stage = depth(&task.id, &by_id, &mut memo);
            if stages.len() <= stage {
                stages.resize_with(stage + 1, Vec::new);
            }
            stages[stage].push(task);
        }
        stages
    }
}

/// What is wrong with a TOML file, with the line it is on when the parser knows it.
pub(crate) fn toml_message(text: &str, error: &toml::de::Error) -> String {
    let line = error
        .span()
        .map(|span| text[..span.start.min(text.len())].matches('\n').count() + 1);
    match line {
        Some(line) => format!("line {line}: {}", error.message()),
        None => error.message().to_owned(),
    }
}

/// Parse and check a team file. The result is safe to schedule: IDs are unique,
/// every dependency exists and there is no cycle.
pub fn parse_team(text: &str) -> Result<TeamFile> {
    let file: TeamFile =
        toml::from_str(text).map_err(|e| Error::BadTeam(toml_message(text, &e)))?;
    validate(&file)?;
    Ok(file)
}

fn validate(file: &TeamFile) -> Result<()> {
    if file.schema != TEAM_SCHEMA {
        return Err(Error::BadTeam(format!(
            "schema {} is not supported, expected {TEAM_SCHEMA}",
            file.schema
        )));
    }
    if file.goal.trim().is_empty() {
        return Err(Error::MissingGoal);
    }
    if file.task.is_empty() {
        return Err(Error::BadTeam("no tasks".into()));
    }
    if let Some(n) = file.parallelism {
        clamp_parallelism(n)?;
    }
    for model in file.models.values() {
        validate_model(model)?;
    }
    let mut ids: HashMap<&str, &TeamTask> = HashMap::new();
    for task in &file.task {
        let id_ok = !task.id.is_empty()
            && task
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !id_ok {
            return Err(Error::BadTeam(format!(
                "task id {:?} may only use letters, digits, '_' and '-'",
                task.id
            )));
        }
        if ids.insert(&task.id, task).is_some() {
            return Err(Error::BadTeam(format!("duplicate task id: {}", task.id)));
        }
        if task.prompt.trim().is_empty() {
            return Err(Error::MissingPrompt);
        }
        if let Some(model) = &task.model {
            validate_model(model)?;
        }
        validate_pass(task.kind, &task.pass)?;
    }
    for task in &file.task {
        if let Some(missing) = task.depends.iter().find(|d| !ids.contains_key(d.as_str())) {
            return Err(Error::BadTeam(format!(
                "task {} depends on {missing}, which does not exist",
                task.id
            )));
        }
    }
    // Depth-first walk: a task met again while it is still on the path closes a cycle.
    fn visit<'a>(
        id: &'a str,
        ids: &HashMap<&'a str, &'a TeamTask>,
        done: &mut Vec<&'a str>,
        path: &mut Vec<&'a str>,
    ) -> Result<()> {
        if let Some(start) = path.iter().position(|seen| *seen == id) {
            return Err(Error::Cycle(path[start..].join(" -> ")));
        }
        if done.contains(&id) {
            return Ok(());
        }
        path.push(id);
        for dep in &ids[id].depends {
            visit(dep, ids, done, path)?;
        }
        path.pop();
        done.push(id);
        Ok(())
    }
    let (mut done, mut path) = (Vec::new(), Vec::new());
    for task in &file.task {
        visit(&task.id, &ids, &mut done, &mut path)?;
    }
    Ok(())
}
