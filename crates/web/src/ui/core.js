const root = document.documentElement;
const CONTROL = root.dataset.control === "yes";
const ALLOW_FULL = root.dataset.full === "yes";
const KINDS = ["claude", "codex", "agy", "grok", "opencode"];
const MONOGRAM = { claude: "Cl", codex: "Cx", agy: "Ag", grok: "Gk", opencode: "Oc" };
const SVG_NS = "http://www.w3.org/2000/svg";

// The address carries the token once. It is kept for this tab and taken out of the
// address bar, so that it does not end up in a screenshot or a bookmark by accident.
const token = (() => {
  const given = new URLSearchParams(location.search).get("token");
  let kept = null;
  try {
    kept = sessionStorage.getItem("rainbow-token");
    if (given) sessionStorage.setItem("rainbow-token", given);
  } catch {
    // Storage can be switched off; the page then works until it is reloaded.
  }
  if (given) history.replaceState(null, "", location.pathname + location.hash);
  return given || kept || "";
})();

/** Build an element. Props: class, text, on, data, and plain attributes. */
function h(tag, props, ...kids) {
  return fill(document.createElement(tag), props, kids);
}

function svg(tag, props, ...kids) {
  return fill(document.createElementNS(SVG_NS, tag), props, kids);
}

function fill(node, props, kids) {
  for (const [key, value] of Object.entries(props || {})) {
    if (value === null || value === undefined || value === false) continue;
    if (key === "class") node.setAttribute("class", value);
    else if (key === "text") node.textContent = value;
    else if (key === "on")
      for (const [type, fn] of Object.entries(value)) node.addEventListener(type, fn);
    else if (key === "data") Object.assign(node.dataset, value);
    else if (key === "value" || key === "checked" || key === "disabled" || key === "selected")
      node[key] = value;
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const kid of kids.flat(Infinity)) {
    if (kid === null || kid === undefined || kid === false) continue;
    node.append(kid.nodeType ? kid : document.createTextNode(String(kid)));
  }
  return node;
}

function clear(node) {
  node.replaceChildren();
  return node;
}

/** Add children the way `h` does: lists are flattened, nothing is added for null. */
function put(node, ...kids) {
  return fill(node, null, kids);
}

class CallError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

/** Run one of rAInbow's tools and return its data. */
async function call(tool, args = {}) {
  let response;
  try {
    response = await fetch(`/api/call/${tool}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify(args),
    });
  } catch {
    throw new CallError("offline", "The dashboard is not answering. Is rainbow web still running?");
  }
  let body = null;
  try {
    body = await response.json();
  } catch {
    throw new CallError("io", `Unexpected answer (${response.status})`);
  }
  if (!body.ok) throw new CallError(body.error.code, body.error.message);
  return body.data;
}

let toastTimer = 0;
function toast(message) {
  document.querySelector(".toast")?.remove();
  const note = h("div", { class: "toast", role: "status", text: message });
  document.body.append(note);
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => note.remove(), 6000);
}

/** Run an action from a button and say so when it fails. */
async function act(work) {
  try {
    return await work();
  } catch (error) {
    toast(error.message);
    return undefined;
  }
}

function clip(text, max) {
  const line = String(text ?? "")
    .trim()
    .split("\n")[0];
  return line.length <= max ? line : `${line.slice(0, max - 1)}…`;
}

function clock(ts) {
  const at = new Date(ts);
  if (Number.isNaN(at.getTime())) return ts;
  const time = at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const today = new Date().toDateString() === at.toDateString();
  return today ? time : `${at.toLocaleDateString([], { month: "short", day: "numeric" })}, ${time}`;
}

function span(seconds) {
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

function took(start, end) {
  if (!start) return "–";
  const from = new Date(start).getTime();
  const to = end ? new Date(end).getTime() : Date.now();
  return Number.isNaN(from) || Number.isNaN(to) ? "–" : span((to - from) / 1000);
}

function ago(ts) {
  const s = (Date.now() - new Date(ts).getTime()) / 1000;
  if (Number.isNaN(s)) return ts;
  if (s < 10) return "just now";
  if (s < 60) return `${Math.floor(s)}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

function statusWord(status) {
  return String(status).replace("_", " ");
}

function statusMark(status, word) {
  return h("span", { class: `status ${status}`, text: word ?? statusWord(status) });
}

/**
 * A reply as paragraphs, lists and code blocks. Agents write Markdown; this shows the
 * common parts of it and leaves the rest as typed. Text only ever becomes text nodes.
 */
function prose(text) {
  const out = document.createDocumentFragment();
  const inline = (line) => {
    const parts = [];
    const pattern = /`([^`\n]+)`|\*\*([^*\n]+)\*\*/g;
    let from = 0;
    for (const hit of line.matchAll(pattern)) {
      if (hit.index > from) parts.push(line.slice(from, hit.index));
      parts.push(
        hit[1] !== undefined ? h("code", { text: hit[1] }) : h("strong", { text: hit[2] }),
      );
      from = hit.index + hit[0].length;
    }
    if (from < line.length) parts.push(line.slice(from));
    return parts;
  };
  const blocks = String(text)
    .replace(/\r\n?/g, "\n")
    .split(/^```[^\n]*$/m);
  blocks.forEach((block, index) => {
    if (index % 2 === 1) {
      put(out, h("pre", null, h("code", { text: block.replace(/^\n|\n$/g, "") })));
      return;
    }
    for (const chunk of block.split(/\n{2,}/)) {
      const lines = chunk.split("\n").filter((line) => line.trim() !== "");
      if (!lines.length) continue;
      const bullet = /^\s*(?:[-*•]|\d+[.)])\s+/;
      if (lines.every((line) => bullet.test(line))) {
        put(
          out,
          h(
            "ul",
            null,
            lines.map((line) => h("li", null, inline(line.replace(bullet, "")))),
          ),
        );
      } else {
        const heading = lines.length === 1 && /^#{1,6}\s+/.test(lines[0]);
        const kids = lines.flatMap((line, at) => [
          at ? "\n" : null,
          inline(heading ? line.replace(/^#{1,6}\s+/, "") : line),
        ]);
        put(out, h("p", null, heading ? h("strong", null, kids) : kids));
      }
    }
  });
  return out;
}

/** What is known about this installation. Views read it; `load` keeps it fresh. */
const state = {
  agents: [],
  rooms: [],
  activeRuns: [],
  models: [],
  roles: null,
  live: false,
};

async function loadShared() {
  const [agents, rooms, activeRuns, models] = await Promise.all([
    call("list_ais"),
    call("room_list", { all: true }),
    call("run_list", { active: true, limit: 50 }),
    call("list_models"),
  ]);
  Object.assign(state, { agents, rooms, activeRuns, models });
  let lists = document.getElementById("model-lists");
  if (!lists) {
    lists = h("div", { id: "model-lists", hidden: true });
    document.body.append(lists);
  }
  put(
    clear(lists),
    models.map((kind) =>
      h(
        "datalist",
        { id: `models-${kind.kind}` },
        kind.models.map((model) => h("option", { value: model.model, label: model.title })),
      ),
    ),
  );
}

async function loadRoles() {
  state.roles ??= await call("council_roles");
  return state.roles;
}

function agentOf(kind) {
  return state.agents.find((agent) => agent.kind === kind);
}

/** Kinds to offer in a form: the installed ones first. */
function kindOptions(selected) {
  const sorted = [...state.agents].sort((a, b) => Number(b.on_path) - Number(a.on_path));
  return sorted.map((agent) =>
    h("option", {
      value: agent.kind,
      selected: agent.kind === selected,
      text: agent.on_path ? agent.label : `${agent.label} (not installed)`,
    }),
  );
}

function roleOptions(roles, selected, custom) {
  const options = [h("option", { value: "", text: "No role", selected: !selected })];
  for (const role of roles.roles) {
    options.push(
      h("option", {
        value: role.id,
        text: role.title,
        selected: role.id === selected,
        title: role.focus,
      }),
    );
  }
  if (custom && !roles.roles.some((role) => role.id === custom)) {
    options.push(h("option", { value: custom, text: custom, selected: custom === selected }));
  }
  return options;
}

/**
 * A modal form. `build` puts the fields into the form and returns a function that
 * reads them; `submit` gets what it read and may throw to keep the dialog open.
 */
function openDialog({ title, action, danger, build, submit }) {
  const problem = h("span", { class: "error-line", role: "alert" });
  const go = h("button", {
    class: danger ? "btn danger" : "btn primary",
    type: "submit",
    text: action,
  });
  const form = h("form", { method: "dialog" }, h("h2", { text: title }));
  const read = build(form) || (() => ({}));
  const dialog = h("dialog", null, form);
  put(
    form,
    h(
      "div",
      { class: "foot" },
      problem,
      h("button", {
        class: "btn",
        type: "button",
        text: "Cancel",
        on: { click: () => dialog.close() },
      }),
      go,
    ),
  );
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    problem.textContent = "";
    go.disabled = true;
    try {
      await submit(read());
      dialog.close();
    } catch (error) {
      problem.textContent = error.message;
    } finally {
      go.disabled = false;
    }
  });
  dialog.addEventListener("close", () => dialog.remove());
  document.body.append(dialog);
  dialog.showModal();
  return dialog;
}

function field(label, control, hint) {
  return h(
    "label",
    { class: "field" },
    h("span", { text: label }),
    control,
    hint ? h("span", { class: "hint", text: hint }) : null,
  );
}
