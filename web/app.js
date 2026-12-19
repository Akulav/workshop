// Workshop — the whole interface, plain JavaScript, no build step.
// DOM is built with h(); data never goes through innerHTML.

// ---------- helpers ----------

function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'value') el.value = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const kid of kids.flat(Infinity)) {
    if (kid == null || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}

// Fixed icons (constant markup, never data).
const ICON_PATHS = {
  plus: 'M12 5v14M5 12h14',
  gear: 'M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z',
  send: 'M12 19V5M5 12l7-7 7 7',
  stop: 'M7 7h10v10H7z',
  back: 'M15 18l-6-6 6-6',
  x: 'M18 6L6 18M6 6l12 12',
  trash: 'M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6',
  branch: 'M6 3v12M18 9a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9',
  terminal: 'M4 17l6-6-6-6M12 19h8',
  file: 'M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6',
  edit: 'M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z',
  search: 'M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM21 21l-4.3-4.3',
  globe: 'M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM2 12h20M12 2a15 15 0 0 1 0 20 15 15 0 0 1 0-20',
  list: 'M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01',
  spark: 'M12 3v4M12 17v4M3 12h4M17 12h4M5.6 5.6l2.8 2.8M15.6 15.6l2.8 2.8M5.6 18.4l2.8-2.8M15.6 8.4l2.8-2.8',
  chev: 'M9 18l6-6-6-6',
};
function icon(name) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '2');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  const p = document.createElementNS(ns, 'path');
  p.setAttribute('d', ICON_PATHS[name] || ICON_PATHS.spark);
  svg.append(p);
  return svg;
}

async function api(method, path, body) {
  const opts = { method, headers: { 'X-Workshop': '1' }, credentials: 'same-origin' };
  if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  let res;
  try {
    res = await fetch('/api' + path, opts);
  } catch {
    throw new Error("Couldn't reach Workshop. Check your connection and try again.");
  }
  let data = null;
  try { data = await res.json(); } catch { /* empty body */ }
  if (res.status === 401 && path !== '/login' && path !== '/password') {
    state.session = { ...state.session, signed_in: false };
    render();
  }
  if (!res.ok) throw new Error((data && data.error) || `Something went wrong (${res.status}).`);
  return data;
}

function toast(msg, bad = false) {
  const t = h('div', { class: 'toast' + (bad ? ' bad' : '') }, msg);
  document.getElementById('toasts').append(t);
  setTimeout(() => t.remove(), bad ? 6000 : 3200);
}

function sheet(title, body, foot, wide = false) {
  const close = () => { bd.remove(); document.removeEventListener('keydown', esc); };
  const esc = (e) => { if (e.key === 'Escape') close(); };
  const bd = h('div', { class: 'backdrop', onclick: (e) => { if (e.target === bd) close(); } },
    h('div', { class: 'sheet' + (wide ? ' wide' : ''), role: 'dialog', 'aria-label': title },
      h('div', { class: 'sheet-head' }, h('h2', {}, title),
        h('button', { class: 'btn icon ghost', 'aria-label': 'Close', onclick: close }, icon('x'))),
      h('div', { class: 'sheet-body' }, body),
      foot ? h('div', { class: 'sheet-foot' }, foot) : null));
  document.body.append(bd);
  document.addEventListener('keydown', esc);
  const first = bd.querySelector('input, textarea');
  if (first) setTimeout(() => first.focus(), 50);
  return close;
}

function confirmSheet(title, text, action, danger = true) {
  return new Promise((resolve) => {
    let done = false;
    const close = sheet(title, h('p', { class: 'muted' }, text), [
      h('button', { class: 'btn', onclick: () => { close(); resolve(false); } }, 'Cancel'),
      h('button', { class: 'btn primary' + (danger ? ' danger' : ''), onclick: () => { done = true; close(); resolve(true); } }, action),
    ]);
    void done;
  });
}

function busy(btn, fn) {
  return async (...args) => {
    btn.disabled = true;
    try { await fn(...args); } catch (e) { toast(e.message, true); } finally { btn.disabled = false; }
  };
}

const made = () => h('div', { class: 'made' }, 'Made with ', h('span', { class: 'heart' }, '♥'), ' by Akulav');

function ago(ms) {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  const d = new Date(ms);
  return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
}

// ---------- markdown (safe: builds nodes, never HTML strings) ----------

function inline(text) {
  const out = [];
  const re = /(`[^`\n]+`)|(\*\*[^*\n]+\*\*)|(\*[^*\n]+\*)|(\[[^\]\n]+\]\((https?:\/\/[^)\s]+)\))|(https?:\/\/[^\s<>()]+[^\s<>().,;:!?'"])/g;
  let last = 0, m;
  while ((m = re.exec(text))) {
    if (m.index > last) out.push(text.slice(last, m.index));
    const t = m[0];
    if (m[1]) out.push(h('code', {}, t.slice(1, -1)));
    else if (m[2]) out.push(h('strong', {}, t.slice(2, -2)));
    else if (m[3]) out.push(h('em', {}, t.slice(1, -1)));
    else if (m[4]) out.push(h('a', { href: m[5], target: '_blank', rel: 'noopener noreferrer' }, t.slice(1, t.indexOf(']'))));
    else out.push(h('a', { href: t, target: '_blank', rel: 'noopener noreferrer' }, t));
    last = m.index + t.length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

function markdown(src) {
  const root = h('div', { class: 'md' });
  const lines = String(src || '').replace(/\r/g, '').split('\n');
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (/^```/.test(line)) {
      const code = [];
      i++;
      while (i < lines.length && !/^```/.test(lines[i])) code.push(lines[i++]);
      i++;
      root.append(h('pre', {}, h('code', {}, code.join('\n'))));
    } else if (/^\s*[-*] /.test(line)) {
      const ul = h('ul');
      while (i < lines.length && /^\s*[-*] /.test(lines[i])) ul.append(h('li', {}, inline(lines[i++].replace(/^\s*[-*] /, ''))));
      root.append(ul);
    } else if (/^\s*\d+[.)] /.test(line)) {
      const ol = h('ol');
      while (i < lines.length && /^\s*\d+[.)] /.test(lines[i])) ol.append(h('li', {}, inline(lines[i++].replace(/^\s*\d+[.)] /, ''))));
      root.append(ol);
    } else if (/^#{1,6} /.test(line)) {
      root.append(h('h3', {}, inline(line.replace(/^#+ /, ''))));
      i++;
    } else if (/^> ?/.test(line)) {
      const q = [];
      while (i < lines.length && /^> ?/.test(lines[i])) q.push(lines[i++].replace(/^> ?/, ''));
      root.append(h('blockquote', {}, inline(q.join(' '))));
    } else if (!line.trim()) {
      i++;
    } else {
      const p = [];
      while (i < lines.length && lines[i].trim() && !/^(```|\s*[-*] |\s*\d+[.)] |#{1,6} |> ?)/.test(lines[i])) p.push(lines[i++]);
      const para = h('p');
      p.forEach((l, k) => { if (k) para.append(h('br')); para.append(...inline(l)); });
      root.append(para);
    }
  }
  return root;
}

// ---------- state ----------

const state = {
  session: null,
  status: null,
  chats: [],
  current: null,     // chat id, or null for the home screen
  repos: null,       // cached GitHub repositories
  view: null,        // the open chat view (see openChat)
};

// ---------- sign-in ----------

function authScreen() {
  const setup = state.session.setup_needed;
  const err = h('p', { class: 'error-text' });
  const code = h('input', { class: 'input', autocomplete: 'one-time-code', placeholder: 'XXXX-XXXX' });
  const pw = h('input', { class: 'input', type: 'password', autocomplete: setup ? 'new-password' : 'current-password' });
  const pw2 = h('input', { class: 'input', type: 'password', autocomplete: 'new-password' });
  const btn = h('button', { class: 'btn primary big', type: 'submit' }, setup ? 'Create password' : 'Sign in');
  const form = h('form', {
    onsubmit: async (e) => {
      e.preventDefault();
      err.textContent = '';
      if (setup && pw.value !== pw2.value) { err.textContent = "The two passwords don't match."; return; }
      btn.disabled = true;
      try {
        if (setup) await api('POST', '/setup', { code: code.value, password: pw.value });
        else await api('POST', '/login', { password: pw.value });
        await boot();
      } catch (x) {
        err.textContent = x.message;
      } finally {
        btn.disabled = false;
      }
    },
  },
  setup ? h('label', { class: 'field' }, h('span', {}, 'Setup code'), code) : null,
  h('label', { class: 'field' }, h('span', {}, setup ? 'Choose a password' : 'Password'), pw),
  setup ? h('label', { class: 'field' }, h('span', {}, 'Type it again'), pw2) : null,
  err, btn);
  const screen = h('div', { class: 'auth' }, h('div', { class: 'auth-card' },
    h('img', { src: '/icon.svg', alt: '' }),
    h('h1', {}, setup ? 'Welcome to Workshop' : 'Workshop'),
    h('p', {}, setup
      ? 'Enter the setup code from Workshop’s log in AutoNode, then choose a password.'
      : 'Chat with Claude and let it work on your projects.'),
    form, made()));
  setTimeout(() => (setup ? code : pw).focus(), 30);
  return screen;
}

// ---------- shell ----------

const app = document.getElementById('app');

function render() {
  app.replaceChildren();
  if (state.view) { state.view.close(); state.view = null; }
  if (!state.session) return;
  if (!state.session.signed_in) { app.append(authScreen()); return; }
  const main = h('main', { class: 'main' });
  const shell = h('div', { class: 'shell' + (state.current !== undefined && state.mobileOpen ? ' in-chat' : '') }, sidebar(), main);
  app.append(shell);
  if (state.current) state.view = openChat(main, state.current);
  else main.append(home());
}

function go(id, mobileOpen = true) {
  state.current = id;
  state.mobileOpen = mobileOpen;
  render();
}

function sidebar() {
  const list = h('div', { class: 'chat-list' });
  const awake = new Set((state.status && state.status.engine && state.status.engine.awake) || []);
  const groups = [['Today', 86400e3], ['This week', 7 * 86400e3], ['Earlier', Infinity]];
  let gi = -1;
  for (const c of state.chats) {
    const age = Date.now() - c.updated;
    const g = groups.findIndex(([, max]) => age < max);
    if (g !== gi) { gi = g; list.append(h('div', { class: 'group' }, groups[g][0])); }
    list.append(h('button', {
      class: 'chat-item' + (c.id === state.current ? ' active' : ''),
      onclick: () => go(c.id),
    },
    h('span', { class: 'txt' },
      h('span', { class: 'title' }, c.title),
      h('span', { class: 'sub' }, c.repo ? c.repo : 'Just talking', ' · ', ago(c.updated))),
    awake.has(c.id) ? h('span', { class: 'live', title: 'Box is awake' }) : null));
  }
  if (!state.chats.length) list.append(h('p', { class: 'muted small list-empty' }, 'Your chats will appear here.'));
  return h('aside', { class: 'sidebar' },
    h('div', { class: 'side-top' }, h('img', { src: '/icon.svg', alt: '' }), h('strong', {}, 'Workshop'),
      state.status && state.status.preview ? h('span', { class: 'pill wait', title: 'Nothing real runs on this computer' }, h('span', { class: 'dot' }), 'Preview') : null),
    h('div', { class: 'side-new' }, h('button', { class: 'btn', onclick: () => go(null) }, icon('plus'), 'New chat')),
    list,
    h('div', { class: 'side-foot' }, h('button', { class: 'btn', onclick: () => openSettings() }, icon('gear'), 'Settings'), made()));
}

// Shown when this server won't let Workshop make sealed boxes.
function sandboxNotice(g) {
  const sb = g.sandbox;
  if (!sb || !sb.checked || sb.ok) return null;
  return h('div', { class: 'notice' }, h('div', { class: 'grow' },
    h('strong', {}, 'Boxes can’t start on this server'), h('span', { class: 'muted small' }, sb.message)));
}

// ---------- home: start a chat ----------

function home() {
  const s = state.status || {};
  const g = s.engine;
  const wrap = h('div', { class: 'home-inner' },
    h('button', { class: 'btn ghost back', onclick: () => go(null, false) }, icon('back'), 'Chats'),
    h('h1', {}, 'What should we work on?'),
    h('p', { class: 'lead' }, 'Pick a project and tell Claude what you need, or just talk. Every chat gets its own sealed box on your server.'));

  if (s.engine_error) {
    wrap.append(h('div', { class: 'notice' }, h('div', { class: 'grow' }, h('strong', {}, 'Something went wrong'), h('span', { class: 'muted small' }, s.engine_error))));
  } else if (g) {
    const box = sandboxNotice(g);
    if (box) wrap.append(box);
    if (!g.claude) wrap.append(h('div', { class: 'notice' },
      h('div', { class: 'grow' }, h('strong', {}, 'Connect your Claude account'), h('span', { class: 'muted small' }, 'Claude needs it to work in the boxes.')),
      h('button', { class: 'btn primary', onclick: () => openSettings('accounts') }, 'Connect')));
    if (!g.github) wrap.append(h('div', { class: 'notice' },
      h('div', { class: 'grow' }, h('strong', {}, 'Connect GitHub'), h('span', { class: 'muted small' }, 'So Claude can see your projects and you can publish its work.')),
      h('button', { class: 'btn primary', onclick: () => openSettings('accounts') }, 'Connect')));
  }

  const grid = h('div', { class: 'grid' });
  const filter = h('input', { class: 'input', placeholder: 'Search projects', type: 'search' });
  const talk = h('button', { class: 'card talk', onclick: () => startChat(null) },
    h('span', { class: 'name' }, icon('spark'), 'Just talk'),
    h('span', { class: 'desc' }, 'Ask questions, plan, or work in an empty box.'));
  const fill = () => {
    const q = filter.value.trim().toLowerCase();
    grid.replaceChildren(talk);
    for (const r of state.repos || []) {
      if (q && !(r.full_name.toLowerCase().includes(q) || (r.description || '').toLowerCase().includes(q))) continue;
      grid.append(h('button', { class: 'card', onclick: () => startChat(r.full_name) },
        h('span', { class: 'name' }, r.name, r.private ? h('span', { class: 'lock' }, 'Private') : null),
        h('span', { class: 'desc' }, r.description || r.full_name),
        h('span', { class: 'meta' }, r.language ? h('span', {}, r.language) : null, r.pushed_at ? h('span', {}, 'Updated ' + ago(Date.parse(r.pushed_at))) : null)));
    }
  };
  filter.addEventListener('input', fill);
  wrap.append(h('div', { class: 'search' }, h('h2', {}, 'Projects'), g && g.github ? filter : null), grid);
  fill();
  if (g && g.github && !state.repos) {
    api('GET', '/repos').then((r) => { state.repos = r; fill(); }).catch((e) => toast(e.message, true));
  }
  return h('div', { class: 'home' }, wrap);
}

async function startChat(repo) {
  try {
    const chat = await api('POST', '/chats', { repo });
    state.chats.unshift(chat);
    go(chat.id);
  } catch (e) {
    toast(e.message, true);
  }
}

// ---------- chat view ----------

const TOOL_LABELS = {
  Bash: ['terminal', 'Ran'], Read: ['file', 'Read'], Write: ['edit', 'Wrote'], Edit: ['edit', 'Edited'],
  MultiEdit: ['edit', 'Edited'], NotebookEdit: ['edit', 'Edited'], Glob: ['search', 'Found files'], Grep: ['search', 'Searched for'],
  WebFetch: ['globe', 'Opened'], WebSearch: ['globe', 'Searched the web for'], TodoWrite: ['list', 'Updated the plan'],
  Task: ['spark', 'Asked a helper to'], Agent: ['spark', 'Asked a helper to'],
};

function toolSummary(name, input) {
  const [ico, verb] = TOOL_LABELS[name] || ['spark', name];
  const i = input || {};
  const shortPath = (p) => String(p || '').replace(/^\/work\//, '');
  let what = '';
  if (name === 'Bash') what = i.description || i.command;
  else if (['Read', 'Write', 'Edit', 'MultiEdit', 'NotebookEdit'].includes(name)) what = shortPath(i.file_path || i.notebook_path);
  else if (name === 'Glob') what = i.pattern;
  else if (name === 'Grep') what = i.pattern;
  else if (name === 'WebFetch') what = i.url;
  else if (name === 'WebSearch') what = i.query;
  else if (name === 'Task' || name === 'Agent') what = i.description;
  return { ico, verb, what: String(what || '').slice(0, 200) };
}

function toolDetail(name, input) {
  const i = input || {};
  if (name === 'Bash') return '$ ' + (i.command || '');
  if (name === 'Edit') return `- ${i.old_string || ''}\n+ ${i.new_string || ''}`;
  if (name === 'Write') return String(i.content || '').slice(0, 4000);
  if (name === 'TodoWrite' && Array.isArray(i.todos)) {
    return i.todos.map((t) => `${t.status === 'completed' ? '✓' : t.status === 'in_progress' ? '→' : '○'} ${t.content}`).join('\n');
  }
  return JSON.stringify(i, null, 2);
}

function resultText(content) {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) return content.map((c) => (c && c.type === 'text' ? c.text : c && c.type === 'image' ? '[image]' : '')).join('\n');
  return content == null ? '' : JSON.stringify(content);
}

const STATES = {
  queued: ['wait', 'Waiting for a free slot'],
  cloning: ['busy', 'Copying the project'],
  starting: ['busy', 'Starting the box'],
  working: ['busy', 'Working'],
  idle: ['ok', 'Ready'],
  asleep: ['', 'Sleeping'],
  error: ['bad', 'Stopped'],
};

function openChat(main, id) {
  const chat = state.chats.find((c) => c.id === id);
  if (!chat) { main.append(home()); return { close() {} }; }

  let next = 0;
  let source = null;
  let closed = false;
  let working = false;
  let lastClaude = null;     // the current Claude message block (to group text + tools)
  const tools = new Map();   // tool_use_id -> row element

  const pill = h('span', { class: 'pill' }, h('span', { class: 'dot' }), 'Sleeping');
  const stopBtn = h('button', { class: 'btn hidden', onclick: () => stopChat() }, icon('stop'), h('span', { class: 'hide-sm' }, 'Stop'));
  const pubBtn = chat.repo ? h('button', { class: 'btn primary', onclick: () => publish(chat) }, icon('branch'), h('span', { class: 'hide-sm' }, 'Publish')) : null;
  const delBtn = h('button', { class: 'btn icon ghost', title: 'Delete chat', 'aria-label': 'Delete chat', onclick: () => removeChat(chat) }, icon('trash'));
  const title = h('strong', { title: 'Rename', class: 'renamable', onclick: () => rename(chat, title) }, chat.title);
  const head = h('header', { class: 'chat-head' },
    h('button', { class: 'btn icon ghost back', 'aria-label': 'Back', onclick: () => go(null, false) }, icon('back')),
    h('div', { class: 't' }, title, h('span', {}, chat.repo || 'No project — just talking')),
    pill, stopBtn, pubBtn, delBtn);

  const thread = h('div', { class: 'thread' });
  const typing = h('div', { class: 'typing hidden' }, h('i'), h('i'), h('i'));
  const scroller = h('div', { class: 'messages' }, thread, h('div', { class: 'thread' }, typing));

  const input = h('textarea', { rows: 1, placeholder: chat.repo ? `Tell Claude what to do in ${chat.repo.split('/')[1]}…` : 'Message Claude…', 'aria-label': 'Message' });
  const sendBtn = h('button', { class: 'btn primary icon', 'aria-label': 'Send', onclick: () => send() }, icon('send'));
  const hint = h('div', { class: 'hint' }, 'Enter to send · Shift+Enter for a new line');
  const composer = h('div', { class: 'composer' }, h('div', { class: 'composer-box' }, input, sendBtn), hint);

  main.append(head, scroller, composer);

  const nearBottom = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 140;
  const toBottom = () => { scroller.scrollTop = scroller.scrollHeight; };
  const grow = () => { input.style.height = 'auto'; input.style.height = Math.min(input.scrollHeight, 220) + 'px'; };
  input.addEventListener('input', grow);
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); }
  });

  const emptyState = h('div', { class: 'empty-chat' },
    h('h2', {}, chat.repo ? chat.repo.split('/')[1] : 'New chat'),
    h('p', {}, chat.repo
      ? 'Claude gets a fresh copy of this project in its own box. Ask for a fix, a feature, a review, or just questions about the code.'
      : 'Ask anything. Claude has an empty box with internet access, but none of your projects.'),
    h('div', { class: 'suggest' }, (chat.repo
      ? ['Explain how this project is organized', 'Find and fix bugs', 'Run the tests and fix what fails', 'Review the code for security problems']
      : ['Help me plan a new project', 'Explain something to me', 'Write a small script']).map((t) =>
      h('button', { class: 'btn', onclick: () => { input.value = t; grow(); input.focus(); } }, t))));
  thread.append(emptyState);

  function setStatus(st, message) {
    const [cls, label] = STATES[st] || ['', st];
    pill.className = 'pill ' + cls;
    pill.replaceChildren(h('span', { class: 'dot' }), label);
    working = ['queued', 'cloning', 'starting', 'working'].includes(st);
    stopBtn.classList.toggle('hidden', !working);
    typing.classList.toggle('hidden', st !== 'working');
    if (message && (st === 'error' || st === 'asleep' || st === 'queued' || st === 'cloning')) {
      add(h('div', { class: 'note' + (st === 'error' ? ' bad' : '') }, message));
    }
  }

  function add(node) {
    if (emptyState.isConnected) emptyState.remove();
    const stick = nearBottom();
    thread.append(node);
    if (stick) toBottom();
  }

  function claudeBlock() {
    if (!lastClaude) {
      lastClaude = h('div', { class: 'body' });
      add(h('div', { class: 'msg-claude' }, h('div', { class: 'avatar', 'aria-hidden': 'true' }, 'C'), lastClaude));
    }
    return lastClaude;
  }

  function addTool(block) {
    const s = toolSummary(block.name, block.input);
    const out = h('pre', { class: 'hidden' });
    const stateEl = h('span', { class: 'state' }, '…');
    const row = h('div', { class: 'tool running' },
      h('button', { onclick: () => row.classList.toggle('open') },
        h('span', { class: 'ico' }, icon(s.ico)),
        h('span', { class: 'label' }, h('b', {}, s.verb), s.what ? ' ' + s.what : ''),
        stateEl, h('span', { class: 'chev' }, icon('chev'))),
      h('div', { class: 'detail' }, h('pre', {}, toolDetail(block.name, block.input)), out));
    row._out = out;
    row._state = stateEl;
    tools.set(block.id, row);
    const stick = nearBottom();
    claudeBlock().append(row);
    if (stick) toBottom();
  }

  function apply(ev) {
    if (ev.kind === 'user') {
      lastClaude = null;
      add(h('div', { class: 'msg-user' }, h('div', { class: 'bubble' }, ev.text)));
    } else if (ev.kind === 'status') {
      setStatus(ev.state, ev.message);
    } else if (ev.kind === 'publish') {
      lastClaude = null;
      add(h('div', { class: 'note link' }, 'Published to ', h('code', {}, ev.branch), ' — ',
        h('a', { href: ev.url, target: '_blank', rel: 'noopener noreferrer' }, 'open the pull request')));
    } else if (ev.kind === 'claude') {
      const m = ev.msg || {};
      if (m.type === 'assistant' && m.message && Array.isArray(m.message.content)) {
        for (const b of m.message.content) {
          if (b.type === 'text' && b.text && b.text.trim()) {
            const stick = nearBottom();
            claudeBlock().append(markdown(b.text));
            if (stick) toBottom();
          } else if (b.type === 'tool_use') {
            addTool(b);
          }
        }
      } else if (m.type === 'user' && m.message && Array.isArray(m.message.content)) {
        for (const b of m.message.content) {
          if (b.type !== 'tool_result') continue;
          const row = tools.get(b.tool_use_id);
          if (!row) continue;
          const text = resultText(b.content);
          row.classList.remove('running');
          if (b.is_error) row.classList.add('failed');
          row._state.textContent = b.is_error ? 'Failed' : 'Done';
          if (text.trim()) { row._out.textContent = text; row._out.classList.remove('hidden'); }
        }
      } else if (m.type === 'result') {
        lastClaude = null;
        if (m.subtype && m.subtype !== 'success') {
          add(h('div', { class: 'note bad' }, m.subtype === 'error_max_turns'
            ? 'Claude reached its step limit for this message. Say “continue” to let it go on.'
            : 'Claude stopped with an error. Try again, or start a new chat.'));
        } else if (m.duration_ms) {
          add(h('div', { class: 'note done' }, `Finished in ${(m.duration_ms / 1000).toFixed(m.duration_ms < 10000 ? 1 : 0)} s`));
        }
        for (const row of tools.values()) if (row.classList.contains('running')) { row.classList.remove('running'); row._state.textContent = ''; }
      }
    }
  }

  function connect() {
    if (closed) return;
    source = new EventSource(`/api/chats/${id}/events?from=${next}`);
    source.addEventListener('ev', (e) => {
      const ev = JSON.parse(e.data);
      if (ev.n < next) return;
      next = ev.n + 1;
      apply(ev);
    });
    source.addEventListener('ready', () => { toBottom(); });
    source.addEventListener('problem', (e) => { add(h('div', { class: 'note bad' }, JSON.parse(e.data))); });
    source.onerror = () => {
      // The browser reconnects by itself; if the page was signed out, check.
      if (source.readyState === EventSource.CLOSED) {
        setTimeout(connect, 3000);
      }
    };
  }

  async function send() {
    const text = input.value.trim();
    if (!text) return;
    sendBtn.disabled = true;
    try {
      const updated = await api('POST', `/chats/${id}/messages`, { text });
      input.value = '';
      grow();
      Object.assign(chat, updated);
      title.textContent = chat.title;
      state.chats = [chat, ...state.chats.filter((c) => c.id !== id)];
      refreshSidebar();
    } catch (e) {
      toast(e.message, true);
    } finally {
      sendBtn.disabled = false;
      input.focus();
    }
  }

  async function stopChat() {
    try { await api('POST', `/chats/${id}/stop`); } catch (e) { toast(e.message, true); }
  }

  connect();
  setTimeout(() => input.focus(), 30);
  return { close() { closed = true; if (source) source.close(); } };
}

function refreshSidebar() {
  const old = app.querySelector('.sidebar');
  if (old) old.replaceWith(sidebar());
}

function rename(chat, titleEl) {
  const field = h('input', { class: 'input', value: chat.title, maxlength: 80 });
  const save = h('button', { class: 'btn primary' }, 'Save');
  const close = sheet('Rename chat', h('label', { class: 'field' }, h('span', {}, 'Name'), field), [
    h('button', { class: 'btn', onclick: () => close() }, 'Cancel'), save]);
  const go2 = busy(save, async () => {
    const c = await api('PATCH', `/chats/${chat.id}`, { title: field.value });
    chat.title = c.title;
    titleEl.textContent = c.title;
    refreshSidebar();
    close();
  });
  save.addEventListener('click', go2);
  field.addEventListener('keydown', (e) => { if (e.key === 'Enter') go2(); });
}

async function removeChat(chat) {
  const ok = await confirmSheet('Delete this chat?',
    `“${chat.title}” and its box are deleted, including any work Claude hasn't published. This can't be undone.`, 'Delete');
  if (!ok) return;
  try {
    await api('DELETE', `/chats/${chat.id}`);
    state.chats = state.chats.filter((c) => c.id !== chat.id);
    go(null, false);
  } catch (e) {
    toast(e.message, true);
  }
}

function publish(chat) {
  const t = h('input', { class: 'input', value: chat.title, maxlength: 200 });
  const d = h('textarea', { class: 'input', placeholder: 'What changed and why (optional)' });
  const btn = h('button', { class: 'btn primary' }, icon('branch'), 'Publish');
  const body = [
    h('p', { class: 'how' }, 'Claude’s commits go to the branch ', h('code', {}, `workshop/${chat.id.slice(0, 8)}`),
      ' and a pull request opens on GitHub. Nothing reaches your main branch until you merge it there.'),
    h('label', { class: 'field' }, h('span', {}, 'Title'), t),
    h('label', { class: 'field' }, h('span', {}, 'Description'), d),
  ];
  const close = sheet('Publish to GitHub', body, [h('button', { class: 'btn', onclick: () => close() }, 'Cancel'), btn]);
  btn.addEventListener('click', busy(btn, async () => {
    btn.replaceChildren('Publishing…');
    try {
      const r = await api('POST', `/chats/${chat.id}/publish`, { title: t.value, body: d.value });
      close();
      toast('Pull request opened.');
      window.open(r.url, '_blank', 'noopener');
    } finally {
      btn.replaceChildren(icon('branch'), 'Publish');
    }
  }));
}

// ---------- settings ----------

function openSettings(tab = 'accounts') {
  const pages = { accounts, limits, security, about };
  if (!pages[tab]) tab = 'accounts';
  const body = h('div');
  const tabs = [['accounts', 'Accounts'], ['limits', 'Limits'], ['security', 'Security'], ['about', 'About']];
  const bar = h('div', { class: 'tabs' });
  const show = (name) => {
    bar.replaceChildren(...tabs.map(([k, label]) => h('button', { class: k === name ? 'on' : '', onclick: () => show(k) }, label)));
    content.replaceChildren(pages[name]());
  };
  const content = h('div');
  body.append(bar, content);
  sheet('Settings', body, null, true);
  show(tab);
}

async function reloadStatus() {
  state.status = await api('GET', '/status');
}

function accounts() {
  const g = (state.status && state.status.engine) || {};
  const wrap = h('div');
  if (state.status && state.status.engine_error) {
    wrap.append(h('div', { class: 'notice' }, h('div', { class: 'grow' }, h('strong', {}, 'Something went wrong'), h('span', { class: 'muted small' }, state.status.engine_error))));
    return wrap;
  }
  const redraw = () => wrap.replaceWith(accounts());

  const tokenForm = (kind, placeholder, how) => {
    const f = h('input', { class: 'input mono', type: 'password', placeholder, autocomplete: 'off', spellcheck: 'false' });
    const b = h('button', { class: 'btn primary' }, 'Connect');
    b.addEventListener('click', busy(b, async () => {
      await api('POST', `/accounts/${kind}`, { token: f.value });
      await reloadStatus();
      if (kind === 'github') state.repos = null;
      toast(kind === 'github' ? 'GitHub connected.' : 'Claude connected.');
      redraw();
      render();
    }));
    return h('div', {}, how, h('div', { class: 'inline-form' }, f, b));
  };
  const disconnect = (kind, label) => {
    const b = h('button', { class: 'btn danger' }, 'Disconnect');
    b.addEventListener('click', busy(b, async () => {
      if (!(await confirmSheet(`Disconnect ${label}?`, `Workshop forgets the ${label} token. Running boxes keep working until they sleep.`, 'Disconnect'))) return;
      await api('DELETE', `/accounts/${kind}`);
      await reloadStatus();
      state.repos = null;
      redraw();
      render();
    }));
    return b;
  };

  wrap.append(...[
    h('div', { class: 'group-box' }, h('div', { class: 'row' },
      h('div', { class: 'grow' }, h('strong', {}, 'Claude'), h('span', {}, g.claude ? 'Connected' : 'Not connected')),
      g.claude ? disconnect('claude', 'Claude') : null)),
    g.claude ? null : tokenForm('claude', 'sk-ant-…', h('div', { class: 'how' },
      'On any computer with Claude Code installed:',
      h('ol', {}, h('li', {}, 'Run ', h('code', {}, 'claude setup-token'), ' and sign in with your Claude account.'),
        h('li', {}, 'Paste the token it prints here. It stays on your server. Claude uses it inside its boxes.')))),
    h('div', { class: 'gap' }),
    h('div', { class: 'group-box' }, h('div', { class: 'row' },
      h('div', { class: 'grow' }, h('strong', {}, 'GitHub'), h('span', {}, g.github ? `Connected as ${g.github}` : 'Not connected')),
      g.github ? disconnect('github', 'GitHub') : null)),
    g.github ? null : tokenForm('github', 'github_pat_…', h('div', { class: 'how' },
      h('ol', {},
        h('li', {}, 'Open ', h('a', { href: 'https://github.com/settings/personal-access-tokens/new', target: '_blank', rel: 'noopener noreferrer' }, 'GitHub → New fine-grained token'), '.'),
        h('li', {}, 'Choose the repositories Claude may use (all, or just some).'),
        h('li', {}, 'Permissions: ', h('b', {}, 'Contents'), ' and ', h('b', {}, 'Pull requests'), ': Read and write.'),
        h('li', {}, 'Create it and paste it here. Boxes never see it: only Workshop itself uses it, to copy projects and publish.')))),
  ].filter(Boolean));
  return wrap;
}

function limits() {
  const s = state.status || {};
  const l = { ...(s.limits || {}) };
  const c = (s.engine && s.engine.ceiling) || { mem_mb: 4096, cpus: 3, disk_mb: 20480, max_parallel: 2, idle_minutes: 60 };
  const gb = (mb) => (mb / 1024).toFixed(mb % 1024 ? 1 : 0) + ' GB';
  const slider = (key, label, min, max, step, fmt, help) => {
    const val = h('span', {}, fmt(l[key]));
    const r = h('input', { type: 'range', min, max, step, value: Math.min(l[key], max) });
    r.addEventListener('input', () => { l[key] = Number(r.value); val.textContent = fmt(l[key]); });
    return h('div', { class: 'slider' }, h('div', { class: 'top' }, h('span', {}, label), val), r, h('p', {}, help));
  };
  const save = h('button', { class: 'btn primary' }, 'Save limits');
  save.addEventListener('click', busy(save, async () => {
    const r = await api('PUT', '/limits', l);
    state.status.limits = r.limits;
    toast('Limits saved. New and woken boxes use them.');
  }));
  return h('div', {},
    h('p', { class: 'how' }, 'Each chat runs in its own box. These limits keep boxes from slowing down your websites, which always get the processor and disk first. The highest values are what this server has.'),
    h('div', { class: 'group-box' },
      slider('mem_mb', 'Memory per box', 512, c.mem_mb, 256, gb, 'Claude itself needs about 400 MB; builds need more. Checked every 15 seconds: a box over its limit is stopped. For a hard cap on all of Workshop, set a memory limit for the site in AutoNode.'),
      slider('cpus', 'Processor threads per box', 1, c.cpus, 1, (v) => `${v} thread${v === 1 ? '' : 's'}`, 'A cap, not a reservation: websites still come first.'),
      slider('disk_mb', 'Disk per box', 1024, c.disk_mb, 1024, gb, 'The project, its downloads and build files. A box over its limit is stopped.'),
      slider('max_parallel', 'Boxes at the same time', 1, c.max_parallel, 1, (v) => String(v), 'Others wait in a queue.'),
      slider('idle_minutes', 'Sleep after', 1, c.idle_minutes, 1, (v) => `${v} min idle`, 'A sleeping box uses no memory. Your next message wakes it where it left off.')),
    h('div', { class: 'actions' }, save));
}

function security() {
  const cur = h('input', { class: 'input', type: 'password', autocomplete: 'current-password' });
  const pw = h('input', { class: 'input', type: 'password', autocomplete: 'new-password' });
  const change = h('button', { class: 'btn primary' }, 'Change password');
  change.addEventListener('click', busy(change, async () => {
    await api('POST', '/password', { current: cur.value, new: pw.value });
    cur.value = pw.value = '';
    toast('Password changed. Other devices are signed out.');
  }));
  const out = h('button', { class: 'btn' }, 'Sign out');
  out.addEventListener('click', busy(out, async () => { await api('POST', '/logout'); location.reload(); }));
  const all = h('button', { class: 'btn danger' }, 'Sign out everywhere');
  all.addEventListener('click', busy(all, async () => {
    if (!(await confirmSheet('Sign out everywhere?', 'Every browser signed in to Workshop, including this one, has to sign in again.', 'Sign out'))) return;
    await api('POST', '/logout-all');
    location.reload();
  }));
  return h('div', {},
    h('label', { class: 'field' }, h('span', {}, 'Current password'), cur),
    h('label', { class: 'field' }, h('span', {}, 'New password (10 characters or more)'), pw),
    h('div', { class: 'actions spaced' }, change),
    h('div', { class: 'group-box' },
      h('div', { class: 'row' }, h('div', { class: 'grow' }, h('strong', {}, 'This browser')), out),
      h('div', { class: 'row' }, h('div', { class: 'grow' }, h('strong', {}, 'All browsers'), h('span', {}, 'For a lost phone or a shared computer.')), all)));
}

function about() {
  const s = state.status || {};
  const g = s.engine || {};
  const sb = g.sandbox || {};
  const boxes = s.preview ? 'Preview: nothing runs'
    : !sb.checked ? 'Checking…'
    : !sb.ok ? 'Can’t start on this server'
    : sb.shared_proc ? 'Sealed (Landlock)' : 'Sealed';
  return h('div', {},
    h('div', { class: 'about-head' },
      h('img', { src: '/icon.svg', alt: '' }),
      h('h3', {}, 'Workshop'),
      h('p', { class: 'muted small' }, 'Chat with Claude and let it work on your projects in sealed boxes.')),
    h('div', { class: 'group-box' },
      h('div', { class: 'row' }, h('div', { class: 'grow' }, h('strong', {}, 'App')), h('span', { class: 'muted' }, s.version || '?')),
      h('div', { class: 'row' }, h('div', { class: 'grow' }, h('strong', {}, 'Boxes'),
        sb.checked && !sb.ok ? h('span', { class: 'warn' }, sb.message) : null),
      h('span', { class: 'muted' }, boxes)),
      h('div', { class: 'row' }, h('div', { class: 'grow' }, h('strong', {}, 'Claude Code')),
        h('span', { class: 'muted' }, s.preview ? '—' : g.claude_code || 'Installed with the first chat'))),
    made());
}

// ---------- start ----------

async function boot() {
  try {
    state.session = await api('GET', '/session');
    if (state.session.signed_in) {
      const [status, chats] = await Promise.all([api('GET', '/status'), api('GET', '/chats')]);
      state.status = status;
      state.chats = chats;
    }
  } catch (e) {
    state.session = state.session || { signed_in: false, setup_needed: false };
    toast(e.message, true);
  }
  render();
}

// Keep the "awake" dots fresh, but only while the page is visible.
setInterval(async () => {
  if (document.hidden || !state.session || !state.session.signed_in) return;
  try { await reloadStatus(); refreshSidebar(); } catch { /* shown on the next action */ }
}, 30000);

boot();
