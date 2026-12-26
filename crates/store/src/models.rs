use rainbow_types::{AgentPref, Catalog, Error, Kind, ModelRow, ModelSource, Result, now};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::runs::query_all;
use crate::{Store, bump_revision, db, rows};

fn pref(conn: &Connection, kind: Kind) -> Result<AgentPref> {
    Ok(conn
        .query_row(
            "SELECT default_model, observed_default FROM agent_prefs WHERE kind=?1",
            [kind.as_str()],
            |r| {
                Ok(AgentPref {
                    default_model: r.get(0)?,
                    observed_default: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(db)?
        .unwrap_or_default())
}

fn set_pref(conn: &Connection, kind: Kind, column: &str, value: Option<&str>) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO agent_prefs(kind,{column}) VALUES (?1,?2)
             ON CONFLICT(kind) DO UPDATE SET {column}=excluded.{column}"
        ),
        params![kind.as_str(), value],
    )
    .map_err(db)?;
    bump_revision(conn)
}

fn model(conn: &Connection, kind: Kind, name: &str) -> Result<Option<ModelRow>> {
    conn.query_row(
        &format!(
            "SELECT {} FROM models WHERE kind=?1 AND model=?2",
            rows::MODEL
        ),
        params![kind.as_str(), name],
        rows::model,
    )
    .optional()
    .map_err(db)
}

fn put_model(conn: &Connection, row: &ModelRow) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO models({}) VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(kind,model) DO UPDATE SET label=excluded.label,
             resolved=excluded.resolved,source=excluded.source,used_at=excluded.used_at",
            rows::MODEL
        ),
        params![
            row.kind.as_str(),
            row.model,
            row.label,
            row.resolved,
            row.source.as_str(),
            row.used_at,
        ],
    )
    .map_err(db)?;
    Ok(())
}

impl Store {
    /// Everything known about models, for choosing one and for naming agents.
    pub fn catalog(&self) -> Result<Catalog> {
        let conn = self.conn();
        let mut prefs = Vec::new();
        for kind in Kind::ALL {
            prefs.push((*kind, pref(&conn, *kind)?));
        }
        let models = query_all(
            &conn,
            &format!("SELECT {} FROM models ORDER BY kind, rowid", rows::MODEL),
            [],
            rows::model,
        )?;
        Ok(Catalog::new(prefs, models))
    }

    /// Choose the model passed to a CLI when a request names none. `None` goes back
    /// to the CLI's own default.
    pub fn set_default_model(&self, kind: Kind, model: Option<&str>) -> Result<()> {
        set_pref(&self.conn(), kind, "default_model", model)
    }

    /// Remember what a finished turn showed: that `asked` works and which full model
    /// name it ran, or which model the CLI picks when none is asked for.
    pub fn note_model_use(
        &self,
        kind: Kind,
        asked: Option<&str>,
        resolved: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn();
        match asked {
            None => {
                if let Some(resolved) = resolved
                    && pref(&conn, kind)?.observed_default.as_deref() != Some(resolved)
                {
                    set_pref(&conn, kind, "observed_default", Some(resolved))?;
                }
            }
            Some(asked) => {
                let known = model(&conn, kind, asked)?;
                let changed = known
                    .as_ref()
                    .is_none_or(|row| resolved.is_some() && row.resolved.as_deref() != resolved);
                let mut row = known.unwrap_or(ModelRow {
                    kind,
                    model: asked.to_owned(),
                    label: None,
                    resolved: None,
                    source: ModelSource::Used,
                    used_at: None,
                });
                if resolved.is_some_and(|r| r != asked) {
                    row.resolved = resolved.map(str::to_owned);
                }
                row.used_at = Some(now());
                put_model(&conn, &row)?;
                if changed {
                    bump_revision(&conn)?;
                }
            }
        }
        Ok(())
    }

    /// Replace what a CLI's own listing said. Models added by hand stay as they are,
    /// and a model that was used keeps its place after the CLI stops listing it.
    pub fn put_discovered(&self, kind: Kind, listed: &[(String, Option<String>)]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        tx.execute(
            "DELETE FROM models WHERE kind=?1 AND source='discovered' AND used_at IS NULL",
            [kind.as_str()],
        )
        .map_err(db)?;
        tx.execute(
            "UPDATE models SET source='used' WHERE kind=?1 AND source='discovered'",
            [kind.as_str()],
        )
        .map_err(db)?;
        for (name, label) in listed {
            let known = model(&tx, kind, name)?;
            let row = ModelRow {
                kind,
                model: name.clone(),
                label: label
                    .clone()
                    .or(known.as_ref().and_then(|k| k.label.clone())),
                resolved: known.as_ref().and_then(|k| k.resolved.clone()),
                source: match known.as_ref().map(|k| k.source) {
                    Some(ModelSource::Added) => ModelSource::Added,
                    _ => ModelSource::Discovered,
                },
                used_at: known.and_then(|k| k.used_at),
            };
            put_model(&tx, &row)?;
        }
        bump_revision(&tx)?;
        tx.commit().map_err(db)
    }

    /// Add a model by hand, for CLIs that cannot list theirs or list them incompletely.
    pub fn add_model(&self, kind: Kind, name: &str, label: Option<&str>) -> Result<()> {
        let conn = self.conn();
        let known = model(&conn, kind, name)?;
        put_model(
            &conn,
            &ModelRow {
                kind,
                model: name.to_owned(),
                label: label
                    .map(str::to_owned)
                    .or(known.as_ref().and_then(|k| k.label.clone())),
                resolved: known.as_ref().and_then(|k| k.resolved.clone()),
                source: ModelSource::Added,
                used_at: known.and_then(|k| k.used_at),
            },
        )?;
        bump_revision(&conn)
    }

    pub fn remove_model(&self, kind: Kind, name: &str) -> Result<()> {
        let conn = self.conn();
        let changed = conn
            .execute(
                "DELETE FROM models WHERE kind=?1 AND model=?2",
                params![kind.as_str(), name],
            )
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::not_found(format!("Model {name}")));
        }
        bump_revision(&conn)
    }
}
