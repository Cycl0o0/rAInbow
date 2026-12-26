function eventLine(event) {
  const payload = event.payload || {};
  const who = payload.agent ?? event.task_id ?? "agent";
  switch (event.kind) {
    case "task_start":
      return `${who} is working`;
    case "reply": {
      const step = payload.phase
        ? ` (${payload.phase}${payload.round ? `, round ${payload.round}` : ""})`
        : "";
      return `${who} replied${step}`;
    }
    case "error":
      return `${who} failed: ${payload.message ?? "unknown error"}`;
    case "task_end":
      return payload.status === "skipped"
        ? `${event.task_id} skipped${payload.error ? `: ${payload.error}` : ""}`
        : null;
    case "cancel":
      return "Stopping";
    case "log":
      return payload.message ?? null;
    case "tally": {
      const voters = payload.approve.length + payload.reject.length + payload.abstain.length;
      return `Round ${payload.round}: ${payload.approve.length} of ${voters} approve, ${payload.carried ? "the proposal carries" : `${payload.needed} needed`}`;
    }
    case "done":
      return `Run ${statusWord(payload.status ?? "ended")}${payload.error ? `: ${payload.error}` : ""}`;
    default:
      return null;
  }
}

function runsView() {
  const filter = { active: false, kind: "" };
  const table = h("div");
  const kinds = ["", "ask", "relay", "team", "room", "council"];
  const kind = h(
    "select",
    {
      "aria-label": "Kind of run",
      on: {
        change: () => {
          filter.kind = kind.value;
          refresh();
        },
      },
    },
    kinds.map((value) => h("option", { value, text: value || "Every kind" })),
  );
  const active = h("input", {
    type: "checkbox",
    on: {
      change: () => {
        filter.active = active.checked;
        refresh();
      },
    },
  });
  const page = h(
    "div",
    { class: "page" },
    h(
      "header",
      { class: "head" },
      h(
        "div",
        null,
        h("h1", { text: "Runs" }),
        h("p", {
          class: "topic",
          text: "Every question, relay, team, room turn and council, newest first.",
        }),
      ),
    ),
    h(
      "div",
      { class: "toolbar" },
      kind,
      h("label", { class: "check" }, active, "only what is running"),
    ),
    table,
  );

  async function refresh() {
    const args = { limit: 200, active: filter.active };
    if (filter.kind) args.kind = filter.kind;
    const runs = await act(() => call("run_list", args));
    if (!runs) return;
    clear(table);
    if (!runs.length) {
      put(
        table,
        h(
          "div",
          { class: "empty" },
          h("h2", { text: "No runs" }),
          h("p", {
            text: filter.active ? "Nothing is running right now." : "Nothing has run yet.",
          }),
        ),
      );
      return;
    }
    put(
      table,
      h(
        "table",
        { class: "grid" },
        h(
          "thead",
          null,
          h(
            "tr",
            null,
            h("th", { text: "Run" }),
            h("th", { text: "Kind" }),
            h("th", { text: "Status" }),
            h("th", { class: "num", text: "Done" }),
            h("th", { class: "num", text: "Took" }),
            h("th", { text: "Started" }),
            h("th", { text: "Goal" }),
          ),
        ),
        h(
          "tbody",
          null,
          runs.map((run) =>
            h(
              "tr",
              { class: "pick", on: { click: () => (location.hash = `#/run/${run.id}`) } },
              h(
                "td",
                null,
                h("a", { class: "mono", href: `#/run/${run.id}`, text: run.id.slice(0, 8) }),
              ),
              h("td", { text: run.kind }),
              h("td", null, statusMark(run.status)),
              h("td", {
                class: "num",
                text: run.progress.total ? `${run.progress.succeeded}/${run.progress.total}` : "–",
              }),
              h("td", { class: "num", text: took(run.created_at, run.finished_at) }),
              h("td", { text: ago(run.created_at), title: clock(run.created_at) }),
              h(
                "td",
                null,
                h(
                  "div",
                  { class: "goal", title: run.goal },
                  run.room ? h("span", { class: "tag", text: run.room }) : null,
                  run.room ? " " : null,
                  clip(run.goal, 120),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  return {
    mount(container) {
      container.append(page);
      return refresh();
    },
    refresh,
  };
}

function runView(id) {
  const head = h("header", { class: "head" });
  const tasks = h("div", { class: "block" });
  const events = h("div", { class: "events" });
  const page = h(
    "div",
    { class: "page" },
    head,
    tasks,
    h(
      "div",
      { class: "block" },
      h("h2", { class: "section-label", text: "What happened" }),
      events,
    ),
  );
  const open = new Set();
  let cursor = 0;

  async function refresh() {
    let view;
    try {
      view = await call("run_status", { run_id: id });
    } catch (error) {
      put(
        clear(page),
        h(
          "div",
          { class: "empty" },
          h("h2", { text: "This run is not here" }),
          h("p", { text: error.message }),
        ),
      );
      return;
    }
    const run = view.run;
    const stop =
      CONTROL && (run.status === "running" || run.status === "queued")
        ? h("button", {
            class: "btn danger",
            text: run.cancel_requested ? "Stopping…" : "Stop",
            disabled: run.cancel_requested,
            on: {
              click: () => act(() => call("run_cancel", { run_id: run.id }).then(refreshSoon)),
            },
          })
        : null;
    put(
      clear(head),
      h(
        "div",
        null,
        h(
          "h1",
          null,
          `${run.kind[0].toUpperCase()}${run.kind.slice(1)} `,
          h("span", { class: "mono sub", text: run.id.slice(0, 8) }),
        ),
        h("p", { class: "topic goal-text", text: run.goal }),
        h(
          "div",
          { class: "meta" },
          statusMark(run.status),
          run.room
            ? h("a", { href: `#/room/${encodeURIComponent(run.room)}`, text: `room ${run.room}` })
            : null,
          h("span", { class: "mono", text: run.dir }),
          h("span", { text: `${run.auto} mode` }),
          h("span", { text: `started ${clock(run.created_at)}` }),
          h("span", { text: `took ${took(run.created_at, run.finished_at)}` }),
        ),
        run.error && run.status !== "succeeded"
          ? h("p", { class: "error-line", text: run.error })
          : null,
      ),
      h("div", { class: "actions" }, stop),
    );
    clear(tasks);
    if (view.tasks.length) {
      put(
        tasks,
        h("h2", { class: "section-label", text: "Tasks" }),
        h(
          "table",
          { class: "grid" },
          h(
            "thead",
            null,
            h(
              "tr",
              null,
              h("th", { text: "Task" }),
              h("th", { text: "Agent" }),
              h("th", { text: "Status" }),
              h("th", { class: "num", text: "Took" }),
              h("th", { text: "Note" }),
            ),
          ),
          h(
            "tbody",
            null,
            view.tasks.flatMap((task) => {
              const key = task.id;
              const row = h(
                "tr",
                {
                  class: "pick",
                  "aria-expanded": String(open.has(key)),
                  on: {
                    click: () => {
                      if (!open.delete(key)) open.add(key);
                      refresh();
                    },
                  },
                },
                h("td", { class: "mono", text: task.id }),
                h(
                  "td",
                  null,
                  task.name.toLowerCase() === agentOf(task.kind)?.label.toLowerCase()
                    ? task.agent
                    : `${task.name} · ${task.agent}`,
                ),
                h("td", null, statusMark(task.status)),
                h("td", { class: "num", text: took(task.started_at, task.finished_at) }),
                h("td", { class: "sub", text: clip(task.error ?? task.stats ?? "", 90) }),
              );
              if (!open.has(key)) return [row];
              const body = task.text ?? task.error ?? "Nothing was returned.";
              const asked = task.prompt
                ? [
                    h("div", { class: "sub", text: "Asked" }),
                    h("div", { class: "reply", text: task.prompt }),
                  ]
                : null;
              return [
                row,
                h(
                  "tr",
                  null,
                  h(
                    "td",
                    { colspan: 5 },
                    asked,
                    h("div", { class: "sub", text: task.text ? "Answered" : "Ended with" }),
                    h("div", { class: "reply", text: body }),
                  ),
                ),
              ];
            }),
          ),
        ),
      );
    }
    const fresh = await act(() => call("run_logs", { run_id: id, after: cursor, limit: 2000 }));
    for (const event of fresh || []) {
      cursor = Math.max(cursor, event.id);
      const line = eventLine(event);
      if (line)
        put(
          events,
          h(
            "div",
            null,
            h("time", { datetime: event.ts, text: new Date(event.ts).toLocaleTimeString() }),
            h("span", { text: line }),
          ),
        );
    }
    if (!events.children.length && !events.dataset.empty) {
      events.dataset.empty = "yes";
      put(events, h("p", { class: "hint", text: "Nothing yet." }));
    } else if (events.children.length > 1) {
      events.querySelector("p.hint")?.remove();
    }
  }

  return {
    mount(container) {
      container.append(page);
      return refresh();
    },
    refresh,
  };
}

function agentsView() {
  const list = h("div");
  const page = h(
    "div",
    { class: "page" },
    h(
      "header",
      { class: "head" },
      h(
        "div",
        null,
        h("h1", { text: "Agents and models" }),
        h("p", {
          class: "topic",
          text: "The CLIs rAInbow can run, and the model each one uses when a request names none.",
        }),
      ),
    ),
    list,
  );
  const busy = new Set();

  async function refresh() {
    await act(loadShared);
    put(clear(list), ...state.models.map(card));
  }

  function card(kind) {
    const agent = agentOf(kind.kind);
    const change = (work) =>
      act(async () => {
        await work();
        await refresh();
        refreshSoon();
      });
    const rows = kind.models.map((model) =>
      h(
        "tr",
        null,
        h("td", { class: "mono", text: model.model }),
        h(
          "td",
          null,
          model.title,
          model.resolved && model.resolved !== model.model
            ? h("div", { class: "sub mono", text: model.resolved })
            : null,
        ),
        h("td", { class: "sub", text: model.source }),
        h("td", { class: "sub", text: model.used_at ? ago(model.used_at) : "–" }),
        h(
          "td",
          null,
          model.is_default
            ? h("span", { class: "tag", text: "default" })
            : CONTROL
              ? h("button", {
                  class: "btn small",
                  text: "Make default",
                  on: {
                    click: () =>
                      change(() =>
                        call("set_default_model", { kind: kind.kind, model: model.model }),
                      ),
                  },
                })
              : null,
          CONTROL && model.source === "added"
            ? h("button", {
                class: "btn small quiet",
                text: "Remove",
                on: {
                  click: () =>
                    change(() => call("remove_model", { kind: kind.kind, model: model.model })),
                },
              })
            : null,
        ),
      ),
    );
    const tools = [];
    if (CONTROL) {
      const name = h("input", {
        type: "text",
        placeholder: "a model name",
        "aria-label": `A model name for ${kind.label}`,
      });
      tools.push(
        name,
        h("button", {
          class: "btn",
          text: "Add to the list",
          on: {
            click: () =>
              name.value.trim() &&
              change(() => call("add_model", { kind: kind.kind, model: name.value.trim() })),
          },
        }),
        h("button", {
          class: "btn",
          text: "Make it the default",
          on: {
            click: () =>
              name.value.trim() &&
              change(() =>
                call("set_default_model", { kind: kind.kind, model: name.value.trim() }),
              ),
          },
        }),
      );
      if (kind.default_model) {
        tools.push(
          h("button", {
            class: "btn",
            text: "Follow the CLI's own default",
            on: {
              click: () =>
                change(() => call("set_default_model", { kind: kind.kind, model: null })),
            },
          }),
        );
      }
      if (kind.can_discover && kind.installed) {
        const asking = busy.has(kind.kind);
        tools.push(
          h("button", {
            class: "btn",
            text: asking ? "Asking…" : "Ask the CLI for its models",
            disabled: asking,
            on: {
              click: async () => {
                busy.add(kind.kind);
                await refresh();
                const found = await act(() => call("discover_models", { kind: kind.kind }));
                busy.delete(kind.kind);
                const asked = found?.asked[0];
                if (asked)
                  toast(
                    asked.found === null
                      ? `${asked.label}: ${asked.note ?? "no answer"}`
                      : `${asked.label} listed ${asked.found} ${asked.found === 1 ? "model" : "models"}.`,
                  );
                await refresh();
              },
            },
          }),
        );
      }
    }
    return h(
      "section",
      { class: `panel agent k-${kind.kind}` },
      h(
        "div",
        { class: "agent-head" },
        h("h2", null, h("i", { class: "swatch" }), kind.agent),
        agent?.path
          ? h("span", { class: "sub mono", text: agent.path })
          : h("span", { class: "tag", text: "not installed" }),
      ),
      h(
        "p",
        { class: "hint" },
        kind.default_model
          ? `Runs ${kind.default_model} when a request names no model.`
          : kind.observed_default
            ? `Follows the CLI's own default, last seen as ${kind.observed_default}.`
            : "Follows the CLI's own default. Its name shows here once the CLI has answered a question.",
      ),
      rows.length
        ? h(
            "table",
            { class: "grid block" },
            h(
              "thead",
              null,
              h(
                "tr",
                null,
                ["Model", "Shown as", "Source", "Last used", ""].map((text) => h("th", { text })),
              ),
            ),
            h("tbody", null, rows),
          )
        : h("p", {
            class: "hint block",
            text: "No models are listed for this CLI yet. Any name it accepts can still be used.",
          }),
      tools.length ? h("div", { class: "agent-tools" }, tools) : null,
    );
  }

  return {
    mount(container) {
      container.append(page);
      return refresh();
    },
    refresh: async () => {
      // A list someone is typing next to is not rebuilt under their hands.
      if (!list.contains(document.activeElement) || document.activeElement.tagName !== "INPUT")
        await refresh();
    },
  };
}

function homeView() {
  const page = h("div", { class: "page" });
  return {
    mount(container) {
      container.append(page);
      this.refresh();
    },
    refresh() {
      const first = state.rooms.find((room) => !room.closed_at) ?? state.rooms[0];
      if (first) {
        location.replace(`#/room/${encodeURIComponent(first.name)}`);
        return;
      }
      const installed = state.agents.filter((agent) => agent.on_path).map((agent) => agent.label);
      put(
        clear(page),
        h(
          "div",
          { class: "empty" },
          h("h2", { text: "No rooms yet" }),
          h("p", {
            text: "A room seats agents around one conversation. Each keeps its own model and brief, and all of them read the same transcript.",
          }),
          h(
            "p",
            { class: "block" },
            CONTROL
              ? h("button", { class: "btn primary", text: "New room", on: { click: newRoom } })
              : h(
                  "span",
                  null,
                  "Create one in a terminal: ",
                  h("code", { text: "rainbow room create NAME AGENT..." }),
                ),
          ),
          h("p", {
            class: "hint block",
            text: installed.length
              ? `Installed here: ${installed.join(", ")}.`
              : "None of the five CLIs is installed on this machine yet.",
          }),
        ),
      );
    },
  };
}

/** A list of member rows that can grow, each an agent with its model, name and role. */
function memberRows(roles, initial) {
  const box = h("div", { class: "members" });
  const rows = [];
  const add = (seat = {}) => {
    const fallback = state.agents.find((agent) => agent.on_path)?.kind ?? "claude";
    const kind = h("select", { "aria-label": "Agent" }, kindOptions(seat.kind ?? fallback));
    const model = h("input", {
      type: "text",
      placeholder: "default model",
      "aria-label": "Model",
      value: seat.model ?? "",
    });
    const relist = () => model.setAttribute("list", `models-${kind.value}`);
    kind.addEventListener("change", relist);
    relist();
    const memberName = h("input", {
      type: "text",
      placeholder: "name (optional)",
      "aria-label": "Name",
      value: seat.name ?? "",
    });
    const role = h("select", { "aria-label": "Role" }, roleOptions(roles, seat.role ?? ""));
    const row = h("div", { class: "m" }, kind, model, memberName, role);
    const entry = {
      row,
      read: () => {
        const spec = { kind: kind.value };
        if (model.value.trim()) spec.model = model.value.trim();
        if (memberName.value.trim()) spec.name = memberName.value.trim();
        if (role.value) spec.role = role.value;
        return spec;
      },
    };
    put(
      row,
      h("button", {
        class: "btn quiet",
        type: "button",
        text: "Remove",
        on: {
          click: () => {
            rows.splice(rows.indexOf(entry), 1);
            row.remove();
          },
        },
      }),
    );
    rows.push(entry);
    put(box, row);
  };
  const reset = (seatList) => {
    rows.length = 0;
    clear(box);
    seatList.forEach(add);
  };
  reset(initial);
  return { box, add, reset, read: () => rows.map((entry) => entry.read()) };
}

function placeFields(form) {
  const dir = h("input", { type: "text", placeholder: "where rainbow web was started" });
  const auto = h(
    "select",
    null,
    h("option", { value: "safe", text: "Safe: edit files, ask before the rest" }),
    ALLOW_FULL ? h("option", { value: "full", text: "Full: never ask" }) : null,
  );
  put(
    form,
    h(
      "div",
      { class: "cols" },
      field("Directory the agents work in", dir),
      field("Permissions", auto),
    ),
  );
  return (args) => {
    if (dir.value.trim()) args.cwd = dir.value.trim();
    args.auto = auto.value;
    return args;
  };
}

async function newRoom() {
  const roles = await act(loadRoles);
  if (!roles) return;
  const installed = state.agents.filter((agent) => agent.on_path).map((agent) => agent.kind);
  openDialog({
    title: "New room",
    action: "Create the room",
    build: (form) => {
      const roomName = h("input", {
        type: "text",
        required: true,
        placeholder: "design-review",
        autofocus: true,
      });
      const topic = h("input", { type: "text", placeholder: "What the room is for" });
      const members = memberRows(
        roles,
        installed.slice(0, 2).map((kind) => ({ kind })),
      );
      const lineUp = h(
        "select",
        { "aria-label": "Line-up" },
        h("option", { value: "", text: "Fill with a council line-up…" }),
        roles.modes
          .filter((mode) => mode.roles.length > 1)
          .map((mode) =>
            h("option", { value: mode.mode, text: `${mode.mode}: ${mode.roles.length} seats` }),
          ),
      );
      lineUp.addEventListener("change", () => {
        const picked = roles.modes.find((mode) => mode.mode === lineUp.value);
        const pool = installed.length ? installed : ["claude"];
        if (picked)
          members.reset(
            picked.roles.map((role, index) => ({ kind: pool[index % pool.length], role })),
          );
        lineUp.value = "";
      });
      put(
        form,
        h("div", { class: "cols" }, field("Name", roomName), field("Topic", topic)),
        h(
          "div",
          null,
          h("div", { class: "rail-label" }, h("span", { text: "Members" }), lineUp),
          members.box,
        ),
        h(
          "div",
          null,
          h("button", {
            class: "btn small",
            type: "button",
            text: "Add a member",
            on: { click: () => members.add() },
          }),
        ),
      );
      const place = placeFields(form);
      return () =>
        place({ name: roomName.value.trim(), topic: topic.value.trim(), agents: members.read() });
    },
    submit: async (args) => {
      const room = await call("room_create", args);
      location.hash = `#/room/${encodeURIComponent(room.name)}`;
      refreshSoon();
    },
  });
}

async function callCouncil() {
  const roles = await act(loadRoles);
  if (!roles) return;
  openDialog({
    title: "Call a council",
    action: "Call the council",
    build: (form) => {
      const motion = h("textarea", {
        rows: 4,
        required: true,
        placeholder: "What should the council decide?",
        autofocus: true,
      });
      const mode = h(
        "select",
        null,
        roles.modes.map((one) =>
          h("option", {
            value: one.mode,
            selected: one.mode === "standard",
            text:
              one.roles.length > 1
                ? `${one.mode}: ${one.roles.length} members, ${one.rounds} ${one.rounds === 1 ? "round" : "rounds"}`
                : `${one.mode}: the chair picks the roles`,
          }),
        ),
      );
      const rounds = h("input", {
        type: "number",
        min: 1,
        max: roles.max_rounds,
        placeholder: "by line-up",
      });
      const threshold = h("input", {
        type: "number",
        min: 50,
        max: 100,
        value: Math.round(roles.threshold * 100),
      });
      const execute = h("input", { type: "checkbox" });
      const picks = state.agents.map((agent) => {
        const on = h("input", {
          type: "checkbox",
          checked: agent.on_path,
          disabled: !agent.on_path,
        });
        const model = h("input", {
          type: "text",
          list: `models-${agent.kind}`,
          placeholder: "default model",
          "aria-label": `Model for ${agent.label}`,
          disabled: !agent.on_path,
        });
        return {
          agent,
          on,
          model,
          row: h(
            "div",
            { class: "k" },
            h(
              "label",
              { class: "check" },
              on,
              agent.on_path ? agent.label : `${agent.label} (not installed)`,
            ),
            model,
          ),
        };
      });
      put(
        form,
        field("Motion", motion),
        h(
          "div",
          { class: "cols" },
          field("Line-up", mode, "The roles go round the agents ticked below."),
          field("Voting rounds", rounds),
        ),
        h(
          "div",
          { class: "cols" },
          field("Percent of the voters needed", threshold),
          h("label", { class: "check" }, execute, "Carry out the decision and review it"),
        ),
        h(
          "div",
          null,
          h("div", { class: "rail-label" }, h("span", { text: "Agents" })),
          h(
            "div",
            { class: "kinds" },
            picks.map((pick) => pick.row),
          ),
        ),
      );
      const place = placeFields(form);
      return () => {
        const agents = picks
          .filter((pick) => pick.on.checked)
          .map((pick) =>
            pick.model.value.trim()
              ? { kind: pick.agent.kind, model: pick.model.value.trim() }
              : { kind: pick.agent.kind },
          );
        const args = {
          motion: motion.value.trim(),
          mode: mode.value,
          agents,
          threshold: Number(threshold.value) / 100,
        };
        if (rounds.value) args.rounds = Number(rounds.value);
        if (execute.checked) args.execute = true;
        return place(args);
      };
    },
    submit: async (args) => {
      const started = await call("council_run", args);
      const view = await call("run_status", { run_id: started.run_id });
      location.hash = view.run.room
        ? `#/room/${encodeURIComponent(view.run.room)}`
        : `#/run/${started.run_id}`;
      refreshSoon();
    },
  });
}
