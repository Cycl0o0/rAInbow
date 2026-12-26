use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use rainbow_agents::TurnResult;
use rainbow_store::Store;
use rainbow_types::{
    CANCEL_POLL, CancelFlag, ContractError, Kind, RunRecord, RunStatus, SessionRow,
};

pub(crate) type Result<T> = std::result::Result<T, ContractError>;

pub(crate) struct Run<'a> {
    pub store: Option<&'a Store>,
    pub record: RunRecord,
}

impl Run<'_> {
    pub fn start(&mut self) -> Result<()> {
        if let Some(store) = self.store {
            match store.get_run(&self.record.id) {
                Ok(previous) => {
                    if previous.kind != self.record.kind
                        || !matches!(previous.status, RunStatus::Queued | RunStatus::Running)
                        || !store.tasks(&previous.id)?.is_empty()
                    {
                        return Err(ContractError::Io("Run ID already in use".into()));
                    }
                    self.record.created_at = previous.created_at;
                    self.record.parent_client = previous.parent_client;
                    self.record.cancel_requested = previous.cancel_requested;
                    store.update_run(&self.record)?;
                }
                Err(ContractError::NotFound) => store.insert_run(&self.record)?,
                Err(error) => return Err(error),
            }
        }
        self.event(None, "run_status", &object(&[("status", "running")]))
    }

    pub fn event(&self, task: Option<&str>, kind: &str, payload: &str) -> Result<()> {
        if let Some(store) = self.store {
            store.append_event(&self.record.id, task, kind, payload)?;
        }
        Ok(())
    }

    pub fn finish(&mut self, status: RunStatus, error: Option<&ContractError>) -> Result<()> {
        self.record.status = status;
        self.record.updated_at = now();
        self.record.finished_at = Some(self.record.updated_at.clone());
        self.record.error = error.map(ToString::to_string);
        if status == RunStatus::Cancelled {
            self.record.cancel_requested = true;
        }
        if let Some(store) = self.store {
            store.update_run(&self.record)?;
        }
        if status == RunStatus::Cancelled {
            self.event(None, "cancel", "{}")?;
        }
        let payload = object(&[("status", status.as_str())]);
        self.event(None, "run_status", &payload)?;
        self.event(None, "done", &payload)
    }

    pub fn refresh_cancel(&self, flag: &CancelFlag) -> Result<()> {
        if let Some(store) = self.store
            && store.cancel_requested(&self.record.id)?
        {
            flag.cancel();
        }
        Ok(())
    }

    pub fn record_origin(&self, kind: Kind, dir: &Path, result: &TurnResult) -> Result<()> {
        if let (Some(store), Some(session)) = (self.store, result.outcome.session.as_ref())
            && !session.trim().is_empty()
            // Grok echoes the preset even when the adapter was stopped before spawning.
            && (kind != Kind::Grok || result.exit.is_some())
        {
            store.put_origin(&SessionRow {
                kind,
                dir: path_string(dir)?,
                session_id: session.clone(),
                updated_at: now(),
            })?;
        }
        Ok(())
    }
}

/// Watch cancellation while a synchronous turn is blocked in its adapter.
pub(crate) struct CancelWatch {
    stop: mpsc::Sender<()>,
    join: Option<JoinHandle<Result<()>>>,
}

impl CancelWatch {
    pub fn start(store: Arc<Store>, id: String, flag: CancelFlag) -> Result<Self> {
        let (stop, rx) = mpsc::channel();
        let join = thread::Builder::new()
            .name("rainbow-cancel".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(CANCEL_POLL) {
                    match store.cancel_requested(&id) {
                        Ok(false) => {}
                        Ok(true) => {
                            flag.cancel();
                            break;
                        }
                        Err(error) => {
                            flag.cancel();
                            return Err(error);
                        }
                    }
                }
                Ok(())
            })
            .map_err(|e| ContractError::Io(format!("Start cancellation watcher: {e}")))?;
        Ok(Self {
            stop,
            join: Some(join),
        })
    }

    pub fn stop(&mut self) -> Result<()> {
        let _ = self.stop.send(());
        if let Some(join) = self.join.take() {
            join.join()
                .map_err(|_| ContractError::Io("Cancellation watcher stopped".into()))??;
        }
        Ok(())
    }
}

impl Drop for CancelWatch {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

pub(crate) fn path_string(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| ContractError::Io("Directory is not UTF-8".into()))
}

pub(crate) fn object(fields: &[(&str, &str)]) -> String {
    let mut out = String::from("{");
    for (i, (key, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        quote(&mut out, key);
        out.push(':');
        quote(&mut out, value);
    }
    out.push('}');
    out
}

fn quote(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '\0'..='\x1f' => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
}

pub(crate) fn now() -> String {
    let seconds = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64) - i64::from(e.duration().subsec_nanos() != 0),
    };
    utc(seconds)
}

fn utc(seconds: i64) -> String {
    // Gregorian conversion by 400-year eras, with March as the first month.
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let sod = seconds.rem_euclid(86_400);
    let (h, m, s) = (sod / 3600, sod / 60 % 60, sod % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_bounds_and_leap_day() {
        assert_eq!(utc(-1), "1969-12-31T23:59:59Z");
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(4_107_542_400), "2100-03-01T00:00:00Z");
    }

    #[test]
    fn payload_quotes_control_characters() {
        assert_eq!(
            object(&[("text", "é\x00\n\"\\")]),
            r#"{"text":"é\u0000\u000a\"\\"}"#
        );
    }
}
