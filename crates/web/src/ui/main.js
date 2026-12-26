const rail = h("nav", { class: "rail", "aria-label": "rAInbow" });
const main = h("main", { class: "main" });
let view = null;
let refreshTimer = 0;
let refreshing = null;

function themeButton() {
  const order = ["auto", "light", "dark"];
  let theme = "auto";
  try {
    theme = localStorage.getItem("rainbow-theme") || "auto";
  } catch {
    // Without storage the choice lasts until the page is reloaded.
  }
  const button = h("button", { class: "btn quiet small", type: "button" });
  const apply = () => {
    if (theme === "auto") delete root.dataset.theme;
    else root.dataset.theme = theme;
    button.textContent = `Theme: ${theme}`;
  };
  button.addEventListener("click", () => {
    theme = order[(order.indexOf(theme) + 1) % order.length];
    try {
      localStorage.setItem("rainbow-theme", theme);
    } catch {
      // See above.
    }
    apply();
  });
  apply();
  return button;
}

const theme = themeButton();

function renderRail() {
  const here = location.hash || "#/";
  const item = (href, kids, extra = "") =>
    h(
      "a",
      {
        class: `item ${extra}`,
        href,
        "aria-current": here === href || here.startsWith(`${href}/`) ? "page" : null,
      },
      kids,
    );
  const rooms = state.rooms.map((room) => {
    const members = room.members.filter((member) => !member.left_at);
    return item(
      `#/room/${encodeURIComponent(room.name)}`,
      [
        h("span", { class: "grow", text: room.name, title: room.topic || room.name }),
        room.active_run
          ? h("i", { class: "busy-mark", title: "working" })
          : h(
              "span",
              { class: "dots" },
              members
                .slice(0, 6)
                .map((member) => h("i", { class: `k-${member.kind}`, title: member.name })),
            ),
      ],
      room.closed_at ? "closed" : "",
    );
  });
  const active = state.activeRuns.length;
  put(
    clear(rail),
    h(
      "div",
      { class: "brand" },
      h("div", { class: "brand-name", text: "rAInbow" }),
      h(
        "div",
        { class: "brand-bands", "aria-hidden": "true" },
        KINDS.map((kind) => h("i", { class: `k-${kind}` })),
      ),
    ),
    h(
      "div",
      { class: "rail-scroll" },
      h(
        "div",
        { class: "rail-label" },
        h("span", { text: "Rooms" }),
        h("span", { class: "count", text: String(state.rooms.length) }),
      ),
      rooms.length ? rooms : h("p", { class: "rail-empty", text: "None yet" }),
      CONTROL
        ? h(
            "div",
            { class: "rail-actions" },
            h("button", { class: "btn", type: "button", text: "New room", on: { click: newRoom } }),
            h("button", {
              class: "btn",
              type: "button",
              text: "Call a council",
              on: { click: callCouncil },
            }),
          )
        : null,
      h("div", { class: "rail-label" }, h("span", { text: "Activity" })),
      item("#/runs", [
        h("span", { class: "grow", text: "Runs" }),
        active ? h("span", { class: "count", text: `${active} running` }) : null,
      ]),
      item("#/agents", [
        h("span", { class: "grow", text: "Agents and models" }),
        h("span", {
          class: "count",
          text: `${state.agents.filter((agent) => agent.on_path).length} of ${state.agents.length}`,
        }),
      ]),
    ),
    h(
      "div",
      { class: "rail-foot" },
      h(
        "div",
        { class: "row" },
        h("span", {
          class: `link-state${state.live ? "" : " off"}`,
          role: "status",
          text: state.live ? "Live" : "Reconnecting",
        }),
        h("span", {
          text: CONTROL ? (ALLOW_FULL ? "Control, full mode allowed" : "Control") : "Read-only",
        }),
      ),
      h("div", { class: "row" }, h("span", { text: `rAInbow ${root.dataset.version}` }), theme),
    ),
  );
}

function route() {
  const [, name, ...rest] = (location.hash || "#/").slice(1).split("/");
  const arg = decodeURIComponent(rest.join("/"));
  if (name === "room" && arg) return roomView(arg);
  if (name === "run" && arg) return runView(arg);
  if (name === "runs") return runsView();
  if (name === "agents") return agentsView();
  return homeView();
}

function show() {
  view = route();
  clear(main);
  main.scrollTop = 0;
  renderRail();
  view.mount(main);
}

/** Bring everything on screen up to date, once, shortly after the last reason to. */
function refreshSoon() {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(async () => {
    if (refreshing) await refreshing;
    refreshing = (async () => {
      try {
        await loadShared();
        renderRail();
        await view?.refresh();
      } catch (error) {
        if (error.code === "unauthorized") location.reload();
      }
    })();
    await refreshing;
    refreshing = null;
  }, 120);
}

function listen() {
  const stream = new EventSource(`/api/events?token=${encodeURIComponent(token)}`);
  const live = (on) => {
    if (state.live === on) return;
    state.live = on;
    renderRail();
  };
  stream.addEventListener("hello", () => {
    live(true);
    refreshSoon();
  });
  stream.addEventListener("rainbow", refreshSoon);
  stream.addEventListener("change", refreshSoon);
  stream.onerror = () => live(false);
}

async function start() {
  document.getElementById("app").append(rail, main);
  renderRail();
  try {
    await loadShared();
  } catch (error) {
    put(
      clear(main),
      h(
        "div",
        { class: "page" },
        h(
          "div",
          { class: "empty" },
          h("h2", { text: "The dashboard could not load" }),
          h("p", { text: error.message }),
        ),
      ),
    );
    return;
  }
  window.addEventListener("hashchange", show);
  show();
  listen();
  // Durations and "ago" times move on even when nothing happens.
  setInterval(() => state.activeRuns.length && refreshSoon(), 5000);
}

start();
