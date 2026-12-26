'use strict';
// Remove a query credential from the address bar without reloading the page.
if (location.search) history.replaceState(null, '', location.pathname);
const runsNode = document.getElementById('runs');
const detailNode = document.getElementById('detail');
const message = document.getElementById('message');
const connection = document.getElementById('connection');
let selected = null;
let timer = null;
let generation = 0;
const latestReply = new Map();

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}
async function get(path) {
  const response = await fetch(path, {headers: {Authorization: 'Bearer ' + TOKEN}, cache: 'no-store'});
  if (!response.ok) throw new Error('Request failed (' + response.status + ')');
  return response.json();
}
function taskView(task) {
  const card = element('article', undefined, 'task');
  const heading = element('div', undefined, 'task-heading');
  heading.append(element('h3', task.name), element('span', task.kind + ' / ' + task.status, 'meta'));
  card.append(heading);
  if (task.depends.length) card.append(element('p', 'Depends on: ' + task.depends.join(', '), 'meta'));
  if (task.worktree) card.append(element('p', 'Worktree: ' + task.worktree, 'meta'));
  if (task.error) card.append(element('p', task.error));
  if (task.text) card.append(element('pre', task.text.slice(-12000)));
  return card;
}
async function refresh() {
  const current = ++generation;
  try {
    const runs = await get('/api/runs');
    if (current !== generation) return;
    const list = document.createDocumentFragment();
    for (const run of runs) {
      const item = element('li');
      const button = element('button');
      button.type = 'button';
      button.setAttribute('aria-current', String(run.id === selected));
      button.append(element('span', run.kind + ' / ' + run.status, 'meta'), element('span', run.goal || run.id, 'goal'));
      button.addEventListener('click', () => { selected = run.id; refresh(); });
      item.append(button); list.append(item);
    }
    runsNode.replaceChildren(list);
    if (!runs.length) runsNode.append(element('li', 'No runs yet.', 'muted'));
    if (selected) {
      const data = await get('/api/runs/' + encodeURIComponent(selected));
      if (current !== generation) return;
      const summary = element('div', undefined, 'summary');
      summary.append(element('h3', data.run.goal || data.run.id), element('p', data.run.id, 'meta'),
        element('p', data.run.kind + ' / ' + data.run.status, 'meta'), element('p', data.run.dir, 'meta'));
      if (data.run.error) summary.append(element('p', data.run.error));
      const reply = latestReply.get(data.run.id);
      if (reply) {
        summary.append(element('p', 'Latest reply', 'meta'), element('pre', reply));
      }
      const content = document.createDocumentFragment(); content.append(summary);
      if (!data.tasks.length) content.append(element('p', 'No tasks.', 'muted'));
      for (const task of data.tasks) content.append(taskView(task));
      detailNode.replaceChildren(content);
    }
    message.textContent = '';
  } catch (error) { if (current === generation) message.textContent = error.message; }
}
function scheduleRefresh() { clearTimeout(timer); timer = setTimeout(refresh, 150); }
document.getElementById('refresh').addEventListener('click', refresh);
const events = new EventSource('/events?token=' + encodeURIComponent(TOKEN));
events.onopen = () => { connection.textContent = 'Live'; scheduleRefresh(); };
events.onerror = () => { connection.textContent = 'Reconnecting'; };
events.addEventListener('rainbow', event => {
  try {
    const record = JSON.parse(event.data);
    if (record.kind === 'reply' && typeof record.run_id === 'string') {
      let text = record.payload_json;
      try {
        const payload = JSON.parse(text);
        if (typeof payload === 'string') text = payload;
        else if (payload && typeof payload === 'object') text = payload.text || payload.reply || payload.message || text;
      } catch (_) { /* Display the payload as text. */ }
      if (typeof text === 'string') {
        latestReply.delete(record.run_id);
        latestReply.set(record.run_id, text.slice(-12000));
        if (latestReply.size > 500) latestReply.delete(latestReply.keys().next().value);
      }
    }
  } catch (_) { /* Ignore malformed events, then refresh the store snapshot. */ }
  scheduleRefresh();
});
refresh();
