const PLAN = { width: 600, height: 440, cx: 300, cy: 212 };
/** A full table pushes the chairs out towards the walls and makes them a little smaller. */
const ROOMY = { rx: 168, ry: 128, scale: 1 };
const CROWDED = { rx: 188, ry: 142, scale: 0.86 };

const TAG_WORDS = {
  roster: "seats the council",
  position: "position",
  proposal: "proposal",
  approve: "votes to approve",
  reject: "votes to reject",
  abstain: "casts no vote",
  ruling: "ruling",
  work: "work",
  pass: "review: pass",
  fail: "review: fail",
};

const VOTE_MARKS = {
  approve: { path: "M -4 0 L -1 3.5 L 4.5 -3.5", word: "approved" },
  reject: { path: "M -3.5 -3.5 L 3.5 3.5 M 3.5 -3.5 L -3.5 3.5", word: "rejected" },
  abstain: { path: "M -4 0 L 4 0", word: "cast no vote" },
};

/**
 * Where each member sits, as angles around the table: 270 is the far side, 90 the near
 * side, where the operator sits. A chair takes the far side with the others to its
 * left and right; without one, the members spread evenly around the table.
 */
function seating(members) {
  const count = members.length;
  const gap = count > 10 ? 24 : 34;
  const chair = members.findIndex((member) => member.role === "chair");
  if (chair >= 0 && count > 1) {
    const others = members.filter((_, index) => index !== chair);
    const left = Math.ceil(others.length / 2);
    const right = others.length - left;
    const arc = 180 - gap;
    return [
      { member: members[chair], angle: 270 },
      ...others.map((member, index) =>
        index < left
          ? { member, angle: 270 - ((index + 1) * arc) / (left + 0.6) }
          : { member, angle: 270 + ((index - left + 1) * arc) / (right + 0.6) },
      ),
    ];
  }
  const few = { 1: [270], 2: [215, 325], 3: [190, 270, 350] }[count];
  return members.map((member, index) => ({
    member,
    angle: few ? few[index] : 90 + gap + (index * (360 - 2 * gap)) / (count - 1),
  }));
}

function seatPoint(angle, ring) {
  const rad = (angle * Math.PI) / 180;
  return {
    x: PLAN.cx + ring.rx * Math.cos(rad),
    y: PLAN.cy + ring.ry * Math.sin(rad),
    ux: Math.cos(rad),
    uy: Math.sin(rad),
  };
}

/** A chair seen from above, its back to the wall. Lines of text go on the wall side. */
function chair(angle, ring, { classes, label, monogram, lines, mark, onPick }) {
  const at = seatPoint(angle, ring);
  const group = svg("g", { class: `seat ${classes}`, "aria-label": label });
  if (onPick) {
    group.setAttribute("role", "button");
    group.setAttribute("tabindex", "0");
    group.addEventListener("click", onPick);
    group.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        onPick();
      }
    });
  }
  put(group, svg("title", { text: label }));
  if (classes.includes("working"))
    put(group, svg("circle", { class: "pulse", cx: at.x, cy: at.y, r: 18 }));
  put(
    group,
    svg(
      "g",
      {
        transform: `translate(${at.x.toFixed(1)} ${at.y.toFixed(1)}) rotate(${(angle - 90).toFixed(1)}) scale(${ring.scale})`,
      },
      svg("rect", { class: "chair", x: -15, y: -15, width: 30, height: 30, rx: 8 }),
      svg("path", { class: "back", d: "M -13 19 Q 0 25.5 13 19" }),
    ),
    svg("text", { class: "mono-gram", x: at.x, y: at.y, text: monogram }),
  );
  // Text goes on the far side of the chair from the table, so that it never runs
  // into the neighbours: beside the chair along the walls, above or below it elsewhere.
  let anchor = "middle";
  let x = at.x;
  let y = at.uy < 0 ? at.y - 20 - 14 * lines.length : at.y + 32;
  if (Math.abs(at.ux) >= 0.3) {
    anchor = at.ux > 0 ? "start" : "end";
    x = at.x + at.ux * 32 + Math.sign(at.ux) * 4;
    y = at.y + at.uy * 32 - (lines.length - 1) * 7;
  }
  // What does not fit between the chair and the wall is cut; the list below has it whole.
  const room = anchor === "middle" ? 110 : anchor === "start" ? PLAN.width - 12 - x : x - 12;
  lines.forEach((line, index) => {
    const fits = Math.max(4, Math.floor(room / (index ? 6.1 : 6.9)));
    put(
      group,
      svg("text", {
        class: index ? "what" : "who",
        x,
        y: y + 4 + index * 14,
        "text-anchor": anchor,
        text: clip(line, fits),
      }),
    );
  });
  if (mark) {
    const mx = at.x - at.ux * 29 * ring.scale;
    const my = at.y - at.uy * 29 * ring.scale;
    put(
      group,
      svg(
        "g",
        { transform: `translate(${mx.toFixed(1)} ${my.toFixed(1)})` },
        svg("circle", { class: "vote-bg", r: 9 }),
        svg("path", { class: "vote", d: mark.path }),
      ),
    );
  }
  return group;
}

function memberLabel(member, vote) {
  const parts = [member.name, member.role_title, member.agent];
  if (!member.installed) parts.push("not installed");
  else if (member.state !== "idle") parts.push(member.state);
  if (vote) parts.push(VOTE_MARKS[vote].word);
  return parts.filter(Boolean).join(", ");
}

/** How each member voted in the last round, while that council is what the room last did. */
function standingVotes(detail) {
  const council = detail.room.council;
  const tally = council?.tallies.at(-1);
  if (!tally) return {};
  const lastRun = detail.messages.findLast((message) => message.run_id)?.run_id;
  if (lastRun && lastRun !== council.run_id) return {};
  const votes = {};
  for (const kind of ["approve", "reject", "abstain"])
    for (const name of tally[kind]) votes[name] = kind;
  return votes;
}

function drawPlan(plan, detail, selected, pick) {
  const room = detail.room;
  const members = room.members.filter((member) => !member.left_at);
  const votes = standingVotes(detail);
  put(
    clear(plan),
    svg("rect", { class: "walls", x: 8, y: 8, width: 584, height: 424, rx: 12 }),
    svg("line", { class: "door", x1: 506, y1: 432, x2: 556, y2: 432 }),
    svg("path", { class: "door-leaf", d: "M 506 432 L 506 382 A 50 50 0 0 1 556 432" }),
    svg("rect", {
      class: "table",
      x: PLAN.cx - 106,
      y: PLAN.cy - 66,
      width: 212,
      height: 132,
      rx: 66,
    }),
    svg("rect", {
      class: "table-inner",
      x: PLAN.cx - 98,
      y: PLAN.cy - 58,
      width: 196,
      height: 116,
      rx: 58,
    }),
  );
  const working = members.filter((member) => member.state === "working").length;
  const asked = members.filter((member) => member.state !== "idle").length;
  const done = members.filter(
    (member) => member.state === "replied" || member.state === "failed",
  ).length;
  const council = room.council;
  let headline = null;
  let sub = null;
  if (room.active_run) {
    headline = council?.status === "running" ? "Council in session" : "Working";
    sub = working ? `${working} thinking, ${done} of ${asked} done` : `${done} of ${asked} done`;
  } else if (room.closed_at) {
    headline = "Closed";
  } else if (council?.outcome && Object.keys(votes).length) {
    headline = council.outcome === "carried" ? "Carried" : "The chair decided";
    sub = `round ${council.tallies.at(-1).round}`;
  }
  put(
    plan,
    svg("text", {
      class: "nameplate",
      x: PLAN.cx,
      y: headline ? PLAN.cy - 20 : PLAN.cy + 4,
      text: clip(room.name, 20),
    }),
  );
  if (headline)
    put(plan, svg("text", { class: "table-state", x: PLAN.cx, y: PLAN.cy + 5, text: headline }));
  if (sub) put(plan, svg("text", { class: "table-sub", x: PLAN.cx, y: PLAN.cy + 24, text: sub }));

  const crowded = members.length > 8;
  const ring = crowded ? CROWDED : ROOMY;
  for (const { member, angle } of seating(members)) {
    const state = member.installed ? member.state : "absent";
    // A full table has room for one line each; what a member is doing takes it over.
    let second = member.role_title || agentOf(member.kind)?.label || member.kind;
    if (!member.installed) second = "not installed";
    else if (member.state !== "idle") second = member.state;
    const busy = !member.installed || member.state !== "idle";
    put(
      plan,
      chair(angle, ring, {
        classes: `k-${member.kind} ${state}${member.name === selected ? " selected" : ""}${crowded ? " tight" : ""}`,
        label: memberLabel(member, votes[member.name]),
        monogram: MONOGRAM[member.kind] ?? "?",
        lines: crowded && !busy ? [member.name] : [member.name, second],
        mark: VOTE_MARKS[votes[member.name]],
        onPick: () => pick(member.name),
      }),
    );
  }
  put(
    plan,
    chair(90, ring, {
      classes: "you",
      label: "You, the operator of this room",
      monogram: "",
      lines: ["You"],
    }),
  );
}

function councilStrip(council) {
  const voters = (tally) => tally.approve.length + tally.reject.length + tally.abstain.length;
  let standing = statusMark(council.status);
  if (council.status === "running") standing = statusMark("running", "in session");
  else if (council.outcome === "carried") standing = statusMark("succeeded", "carried");
  else if (council.outcome === "ruled") standing = statusMark("succeeded", "decided by the chair");
  return h(
    "section",
    { class: "panel council", "aria-label": "Council" },
    h(
      "div",
      { class: "line" },
      h("strong", { text: "Council" }),
      standing,
      h("span", {
        class: "sub",
        text: `${council.threshold}% of the voters carry a proposal, ${council.rounds} ${council.rounds === 1 ? "round" : "rounds"} at most`,
      }),
      h("a", { class: "sub", href: `#/run/${council.run_id}`, text: "run" }),
    ),
    h("div", { class: "motion", text: council.motion, title: council.motion }),
    council.tallies.length
      ? h(
          "div",
          { class: "rounds" },
          council.tallies.map((tally) =>
            h(
              "div",
              { class: "r" },
              h("span", { text: `Round ${tally.round}` }),
              h(
                "span",
                {
                  class: "meter",
                  role: "img",
                  "aria-label": `${tally.approve.length} approve, ${tally.reject.length} reject, ${tally.abstain.length} without a vote`,
                },
                tally.approve.map((name) => h("i", { class: "yes", title: `${name} approved` })),
                tally.reject.map((name) => h("i", { class: "no", title: `${name} rejected` })),
                tally.abstain.map((name) =>
                  h("i", { class: "none", title: `${name} cast no vote` }),
                ),
              ),
              h("span", {
                class: "sub",
                text: `${tally.approve.length} of ${voters(tally)} approve, ${tally.needed} needed`,
              }),
            ),
          ),
        )
      : null,
  );
}

function messageNode(message) {
  if (message.role === "notice") {
    return h(
      "div",
      { class: "notice", data: { id: message.id } },
      h("span", { text: message.text, title: clock(message.ts) }),
    );
  }
  const you = message.role === "operator";
  return h(
    "article",
    { class: `msg ${you ? "you" : `k-${message.kind}`}`, data: { id: message.id } },
    h("div", { class: "bar" }),
    h(
      "div",
      null,
      h(
        "div",
        { class: "by" },
        h("span", { class: "name", text: you ? "You" : message.author }),
        message.agent ? h("span", { class: "sub", text: message.agent }) : null,
        message.tag
          ? h("span", { class: "tag", text: TAG_WORDS[message.tag] ?? message.tag })
          : null,
        h("time", {
          class: "time",
          datetime: message.ts,
          text: clock(message.ts),
          title: message.stats || null,
        }),
      ),
      h("div", { class: "body" }, prose(message.text)),
    ),
  );
}

function roomView(name) {
  let detail = null;
  let limit = 150;
  let selected = null;
  let shown = [];
  let sheetFor = null;
  const say = { mode: null, to: new Set() };

  const head = h("header", { class: "head" });
  const plan = svg("svg", {
    class: "plan",
    viewBox: `0 0 ${PLAN.width} ${PLAN.height}`,
    role: "group",
    "aria-label": "The room",
  });
  const sheet = h("div");
  const seats = h("div");
  const strip = h("div");
  const log = h("div", { class: "log", "aria-live": "polite" });
  const foot = h("div");
  let composing = null;
  const body = h(
    "div",
    { class: "room" },
    h("div", { class: "room-side" }, h("div", null, plan), sheet, seats),
    h("div", { class: "room-talk" }, strip, log, foot),
  );
  const page = h("div", { class: "page roompage" }, head, body);

  const refresh = async () => {
    try {
      detail = await call("room_show", { room: name, limit });
    } catch (error) {
      put(
        clear(page),
        h(
          "div",
          { class: "empty" },
          h("h2", { text: "This room is not here" }),
          h("p", { text: error.message }),
        ),
      );
      return;
    }
    if (!page.contains(head)) put(clear(page), head, body);
    render();
  };

  const pick = (member) => {
    selected = selected === member ? null : member;
    sheetFor = null;
    render();
  };

  function render() {
    const room = detail.room;
    const members = room.members.filter((member) => !member.left_at);
    if (selected && !members.some((member) => member.name === selected)) selected = null;
    // A room with a chair is a council; that is how it is addressed unless told otherwise.
    say.mode ??= members.some((member) => member.role === "chair") ? "council" : "round";
    renderHead(room);
    drawPlan(plan, detail, selected, pick);
    renderSeats(room, members);
    // A sheet somebody is typing in is left alone until they are done with it.
    if (sheetFor !== selected || !sheet.contains(document.activeElement))
      renderSheet(room, members);
    clear(strip);
    if (room.council) strip.append(councilStrip(room.council));
    renderLog();
    renderFoot(room, members);
  }

  function renderHead(room) {
    const actions = [];
    if (CONTROL) {
      actions.push(
        h("button", { class: "btn", text: "Topic", on: { click: () => editTopic(room) } }),
      );
      actions.push(
        h("button", {
          class: "btn",
          text: room.closed_at ? "Reopen" : "Close",
          on: {
            click: () =>
              act(() =>
                call("room_update", { room: room.name, closed: !room.closed_at }).then(refreshSoon),
              ),
          },
        }),
      );
      actions.push(
        h("button", { class: "btn danger", text: "Delete", on: { click: () => deleteRoom(room) } }),
      );
    }
    put(
      clear(head),
      h(
        "div",
        null,
        h("h1", { text: room.name }),
        room.topic ? h("p", { class: "topic", text: room.topic }) : null,
        h(
          "div",
          { class: "meta" },
          h("span", { class: "mono", text: room.dir }),
          h("span", { text: room.auto === "full" ? "full mode: agents never ask" : "safe mode" }),
          h("span", { text: `${room.messages} ${room.messages === 1 ? "message" : "messages"}` }),
          room.closed_at ? h("span", { text: `closed ${ago(room.closed_at)}` }) : null,
        ),
      ),
      h("div", { class: "actions" }, actions),
    );
  }

  function renderSeats(room, members) {
    const invite =
      CONTROL && !room.closed_at
        ? h("button", {
            class: "btn small",
            text: "Invite",
            on: { click: () => inviteMember(room) },
          })
        : null;
    put(
      clear(seats),
      h("div", { class: "rail-label" }, h("span", { text: `Seats (${members.length})` }), invite),
      members.length
        ? h(
            "table",
            { class: "seats" },
            h(
              "thead",
              null,
              h(
                "tr",
                null,
                ["Name", "Role", "Agent", "Now"].map((text) => h("th", { text })),
              ),
            ),
            h(
              "tbody",
              null,
              members.map((member) =>
                h(
                  "tr",
                  {
                    class: `pick k-${member.kind}${member.name === selected ? " selected" : ""}`,
                    on: { click: () => pick(member.name) },
                  },
                  h("td", null, h("i", { class: "swatch" }), member.name),
                  h("td", { text: member.role_title ?? "–" }),
                  h(
                    "td",
                    null,
                    member.agent,
                    member.installed ? null : h("div", { class: "sub", text: "not installed" }),
                  ),
                  h(
                    "td",
                    null,
                    member.state === "idle" ? "–" : statusMark(member.state),
                    member.error ? h("div", { class: "sub", text: clip(member.error, 80) }) : null,
                  ),
                ),
              ),
            ),
          )
        : h("p", {
            class: "hint",
            text: CONTROL ? "Nobody is seated yet. Invite an agent." : "Nobody is seated yet.",
          }),
    );
  }

  async function renderSheet(room, members) {
    sheetFor = selected;
    clear(sheet);
    const member = members.find((one) => one.name === selected);
    if (!member) return;
    const title = h(
      "div",
      null,
      h("h3", { text: member.name }),
      h("div", {
        class: "sub",
        text: [
          member.agent,
          member.has_session ? "has a conversation going" : "has not spoken yet",
        ].join(" · "),
      }),
    );
    if (!CONTROL) {
      put(
        sheet,
        h(
          "div",
          { class: "panel sheet" },
          title,
          member.role_title
            ? h("div", null, h("span", { class: "sub", text: "Role " }), member.role_title)
            : null,
          member.brief
            ? h("div", null, h("span", { class: "sub", text: "Brief " }), member.brief)
            : null,
        ),
      );
      return;
    }
    const roles = await loadRoles();
    if (sheetFor !== member.name) return;
    const role = h("select", null, roleOptions(roles, member.role ?? "", member.role));
    const model = h("input", {
      type: "text",
      list: `models-${member.kind}`,
      value: member.model ?? "",
      placeholder: "the default",
    });
    const brief = h("textarea", {
      rows: 3,
      value: member.brief,
      placeholder: "What this member should bring or watch for",
    });
    const save = () =>
      act(async () => {
        const change = { room: room.name, member: member.name };
        if (model.value.trim() !== (member.model ?? ""))
          change.model = model.value.trim() || "default";
        if (brief.value.trim() !== member.brief) change.brief = brief.value.trim();
        if (role.value !== (member.role ?? "")) change.role = role.value || "none";
        if (Object.keys(change).length === 2) return;
        await call("room_set_member", change);
        sheetFor = null;
        refreshSoon();
      });
    const dismiss = () =>
      act(async () => {
        await call("room_dismiss", { room: room.name, member: member.name });
        selected = null;
        refreshSoon();
      });
    put(
      sheet,
      h(
        "div",
        { class: "panel sheet" },
        title,
        h("div", { class: "row" }, field("Role", role), field("Model", model)),
        field("Brief", brief),
        h(
          "div",
          { class: "row" },
          h("button", { class: "btn primary", type: "button", text: "Save", on: { click: save } }),
          h("button", {
            class: "btn danger",
            type: "button",
            text: "Dismiss from the room",
            on: { click: dismiss },
          }),
        ),
      ),
    );
  }

  function renderLog() {
    const ids = detail.messages.map((message) => message.id);
    const extends_ =
      shown.length && ids.length >= shown.length && shown.every((id, index) => ids[index] === id);
    const pinned = log.scrollHeight - log.scrollTop - log.clientHeight < 140;
    if (!extends_) {
      clear(log);
      if (detail.earlier) {
        put(
          log,
          h("button", {
            class: "btn quiet earlier",
            text: "Show earlier messages",
            on: {
              click: () => {
                limit += 300;
                shown = [];
                refresh();
              },
            },
          }),
        );
      }
      if (!ids.length) put(log, h("p", { class: "hint", text: "Nothing has been said yet." }));
    }
    const fresh = extends_ ? detail.messages.slice(shown.length) : detail.messages;
    if (fresh.length) log.querySelector("p.hint")?.remove();
    put(log, ...fresh.map(messageNode));
    const first = !shown.length;
    shown = ids;
    if (fresh.length && (pinned || first)) log.scrollTop = log.scrollHeight;
  }

  function renderFoot(room, members) {
    let note = null;
    if (!CONTROL)
      note = "Read-only. Start the dashboard with rainbow web --control to speak from here.";
    else if (room.closed_at) note = "This room is closed. Reopen it to speak.";
    else if (!members.length) note = "Invite an agent before speaking.";
    else if (room.auto === "full" && !ALLOW_FULL)
      note =
        "This room runs agents in full mode. The dashboard drives it only when started with --allow-full.";
    if (note) {
      composing = null;
      put(clear(foot), h("p", { class: "panel readonly-note", text: note }));
      return;
    }
    // The form stays while the room repaints, so a message being typed is not lost.
    if (composing) {
      composing.update(room, members);
      return;
    }
    composing = composer(room, members);
    put(clear(foot), composing.form);
  }

  function composer(room, members) {
    const text = h("textarea", {
      rows: 3,
      placeholder: "Say something to the room",
      "aria-label": "Message",
    });
    const send = h("button", { class: "btn primary", type: "submit", text: "Send" });
    const stop = h("button", { class: "btn danger", type: "button", text: "Stop", hidden: true });
    const chips = h("div", { class: "chips", role: "group", "aria-label": "Who should answer" });
    const opts = h("div", { class: "opts" });
    const rounds = h("input", { type: "number", min: 1, max: 50, "aria-label": "Rounds" });
    const agree = h("input", {
      type: "number",
      min: 1,
      max: 8,
      placeholder: "2",
      "aria-label": "Sign-offs",
    });
    const threshold = h("input", {
      type: "number",
      min: 50,
      max: 100,
      step: 1,
      placeholder: "66",
      "aria-label": "Percent needed",
    });
    const execute = h("input", { type: "checkbox" });
    const modes = [
      ["round", "Round", "Everyone addressed answers once."],
      ["relay", "Relay", "They take turns until they sign off."],
      ["council", "Council", "Positions, the chair's proposal, then a vote."],
    ];
    const seg = h(
      "div",
      { class: "seg", role: "group", "aria-label": "How they answer" },
      modes.map(([mode, label, title]) =>
        h("button", {
          type: "button",
          text: label,
          title,
          "aria-pressed": String(say.mode === mode),
          data: { mode },
          on: {
            click: () => {
              say.mode = mode;
              paint();
            },
          },
        }),
      ),
    );
    let current = room;
    let seated = members;

    function paint() {
      for (const button of seg.children)
        button.setAttribute("aria-pressed", String(button.dataset.mode === say.mode));
      for (const name of [...say.to])
        if (!seated.some((member) => member.name === name)) say.to.delete(name);
      const council = say.mode === "council";
      put(
        clear(chips),
        h("button", {
          class: "chip",
          type: "button",
          text: "Everyone",
          "aria-pressed": String(council || say.to.size === 0),
          disabled: council,
          on: {
            click: () => {
              say.to.clear();
              paint();
            },
          },
        }),
        council
          ? null
          : seated.map((member) =>
              h("button", {
                class: "chip",
                type: "button",
                text: member.name,
                "aria-pressed": String(say.to.has(member.name)),
                on: {
                  click: () => {
                    if (!say.to.delete(member.name)) say.to.add(member.name);
                    paint();
                  },
                },
              }),
            ),
      );
      clear(opts);
      if (say.mode === "relay") {
        put(
          opts,
          h("label", null, "at most ", rounds, " turns"),
          h("label", null, "ends after ", agree, " sign-offs in a row"),
        );
      } else if (council) {
        put(
          opts,
          h("label", null, "up to ", rounds, " voting rounds"),
          h("label", null, threshold, " % must approve"),
          h("label", { class: "check" }, execute, "carry out the decision and review it"),
        );
      }
      text.placeholder = council ? "Put a motion to the council" : "Say something to the room";
      rounds.placeholder = council ? "2" : "8";
      const busy = Boolean(current.active_run);
      send.disabled = busy;
      send.textContent = busy ? "Working…" : council ? "Put the motion" : "Send";
      stop.hidden = !busy;
    }

    const form = h(
      "form",
      { class: "panel composer" },
      text,
      h("div", { class: "bar" }, chips, h("span", { class: "spacer" }), seg),
      h("div", { class: "bar" }, opts, h("span", { class: "spacer" }), stop, send),
    );
    const update = (nextRoom, nextMembers) => {
      current = nextRoom;
      seated = nextMembers;
      paint();
    };
    stop.addEventListener("click", () =>
      act(() => call("run_cancel", { run_id: current.active_run }).then(refreshSoon)),
    );
    text.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) form.requestSubmit();
    });
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const words = text.value.trim();
      if (!words || current.active_run) return;
      const args = { room: current.name, text: words, mode: say.mode };
      if (say.mode !== "council" && say.to.size) args.to = [...say.to];
      if (say.mode !== "round" && rounds.value) args.rounds = Number(rounds.value);
      if (say.mode === "relay" && agree.value) args.agree = Number(agree.value);
      if (say.mode === "council") {
        if (threshold.value) args.threshold = Number(threshold.value) / 100;
        if (execute.checked) args.execute = true;
      }
      send.disabled = true;
      act(async () => {
        await call("room_say", args);
        text.value = "";
        await refresh();
        refreshSoon();
      }).finally(paint);
    });
    paint();
    return { form, update };
  }

  function editTopic(room) {
    openDialog({
      title: `Topic of ${room.name}`,
      action: "Save",
      build: (form) => {
        const topic = h("textarea", {
          rows: 3,
          value: room.topic,
          placeholder: "What this room is for. Every member reads it.",
        });
        put(form, field("Topic", topic));
        return () => ({ room: room.name, topic: topic.value.trim() });
      },
      submit: async (args) => {
        await call("room_update", args);
        refreshSoon();
      },
    });
  }

  function deleteRoom(room) {
    openDialog({
      title: `Delete ${room.name}?`,
      action: "Delete the room",
      danger: true,
      build: (form) => {
        put(
          form,
          h("p", {
            text: "Its members and its transcript are removed. Its runs stay in the run list.",
          }),
        );
      },
      submit: async () => {
        await call("room_delete", { room: room.name });
        location.hash = "#/";
        refreshSoon();
      },
    });
  }

  async function inviteMember(room) {
    const roles = await act(loadRoles);
    if (!roles) return;
    openDialog({
      title: `Invite to ${room.name}`,
      action: "Invite",
      build: (form) => {
        const kind = h("select", null, kindOptions());
        const model = h("input", { type: "text", placeholder: "the default" });
        const relist = () => model.setAttribute("list", `models-${kind.value}`);
        kind.addEventListener("change", relist);
        relist();
        const memberName = h("input", {
          type: "text",
          placeholder: "named after the role or the agent",
        });
        const role = h("select", null, roleOptions(roles, ""));
        const brief = h("textarea", {
          rows: 2,
          placeholder: "Optional: what this member should bring or watch for",
        });
        put(
          form,
          h(
            "div",
            { class: "cols" },
            field("Agent", kind),
            field("Model", model),
            field("Name", memberName),
            field("Role", role),
          ),
          field("Brief", brief),
        );
        return () => {
          const agent = { kind: kind.value };
          if (model.value.trim()) agent.model = model.value.trim();
          if (memberName.value.trim()) agent.name = memberName.value.trim();
          const args = { room: room.name, agent, brief: brief.value.trim() };
          if (role.value) args.role = role.value;
          return args;
        };
      },
      submit: async (args) => {
        await call("room_invite", args);
        refreshSoon();
      },
    });
  }

  return {
    mount(container) {
      container.append(page);
      return refresh();
    },
    refresh,
  };
}
