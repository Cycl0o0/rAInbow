//! `rainbow web`: the dashboard, driven by the same tools as an MCP client.
use std::sync::Arc;

use rainbow_types::{Result, VERSION};
use rainbow_web::{Backend, Event, Server};
use serde_json::Value;

pub use rainbow_web::Options;

use crate::app::{App, Call, Caller};
use crate::text::{err, out};
use crate::tools;
use crate::views::EventView;

struct Dashboard {
    app: Arc<App>,
    caller: Caller,
}

impl Backend for Dashboard {
    fn call(&self, tool: &str, args: Value) -> Option<Result<Value>> {
        tools::exists(tool).then(|| tools::call(&Call::new(&self.app, self.caller), tool, args))
    }

    fn events_after(&self, cursor: i64, limit: u32) -> Result<Vec<Event>> {
        let events = self.app.store()?.all_events_after(cursor, limit)?;
        Ok(events
            .into_iter()
            .map(|event| Event {
                id: event.id,
                json: serde_json::to_string(&EventView::from(event))
                    .unwrap_or_else(|_| "{}".into()),
            })
            .collect())
    }

    fn last_event_id(&self) -> Result<i64> {
        self.app.store()?.last_event_id()
    }

    fn revision(&self) -> Result<i64> {
        self.app.store()?.revision()
    }
}

/// Serve the dashboard until the process is asked to stop.
pub fn serve(app: &Arc<App>, options: &Options) -> Result<()> {
    // The token lives in the state directory, so this command creates it.
    app.store()?;
    let server = Server::bind(app.state_dir(), options)?;
    out(&server.url());
    err(&format!(
        "rAInbow {VERSION} dashboard, {}. Stop it with Ctrl-C.",
        match (options.control, options.allow_full) {
            (false, _) => "read-only (start it with --control to act from the browser)",
            (true, false) => "with control: the page can run agents in safe mode",
            (true, true) => "with control: the page can run agents, full mode included",
        }
    ));
    server.serve(Arc::new(Dashboard {
        app: app.clone(),
        caller: Caller::Web {
            control: options.control,
            allow_full: options.allow_full,
        },
    }))?;
    // Runs started from the page are stopping now; let each record how it ended.
    app.jobs().wait();
    Ok(())
}
