'use strict';

function measuredDelay(value) {
  return Number.isFinite(value) && value > 0 ? value : null;
}

function badge(delay) {
  if (delay === undefined) return ['-', ''];
  if (measuredDelay(delay) === null) return ['超时', ''];
  return [`${delay} ms`, delay < 200 ? 'fast' : delay < 500 ? 'medium' : 'slow'];
}

function groupDelays(names, results) {
  return names.map(name => [name, results && Object.prototype.hasOwnProperty.call(results, name)
    ? measuredDelay(results[name]) : null]);
}

function byDelay(names, values) {
  const rank = name => measuredDelay(values.get(name)) ?? Infinity;
  return names.slice().sort((a, b) => rank(a) - rank(b));
}

function bytes(value) {
  if (!Number.isFinite(value)) return '未连接';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (value >= 1024 && i < units.length - 1) { value /= 1024; i++; }
  return `${value.toFixed(i && value < 100 ? 1 : 0)} ${units[i]}`;
}

const el = id => document.getElementById(id);
const each = (selector, fn) => { for (const item of document.querySelectorAll(selector)) fn(item); };
function text(id, value) {
  if (el(id).textContent !== value) el(id).textContent = value;
}
function add(parent, tag, cls, value) {
  const item = document.createElement(tag);
  item.className = cls;
  if (value !== undefined) item.textContent = value;
  parent.appendChild(item);
  return item;
}
function listen(item, event, fn) {
  item.addEventListener(event, () => {
    try { fn(); } catch (error) { notice(error.message); }
  });
}
function button(parent, label, fn, cls = '') {
  const item = add(parent, 'button', cls, label);
  listen(item, 'click', fn);
  return item;
}
const notices = [];
function renderNotice() {
  const message = notices[0] || '';
  text('message', notices.length > 1
    ? `${message}\n（还有 ${notices.length - 1} 条，关闭后继续显示）` : message);
  el('notice').classList.toggle('hidden', !message);
}
function notice(message) {
  if (!message) { notices.length = 0; renderNotice(); return; }
  if (notices[notices.length - 1] !== message && notices.length < 50) notices.push(message);
  renderNotice();
}
function dismissNotice() {
  notices.shift();
  renderNotice();
}
function call(method, args = {}) {
  let raw;
  try {
    raw = Window.this.xcall(method, JSON.stringify(args));
  } catch (error) {
    throw new Error(`${method} 调用失败：${error.message || error}`);
  }
  let reply;
  try {
    reply = JSON.parse(raw);
  } catch {
    throw new Error(`${method} 返回了无法解析的响应：${String(raw).slice(0, 200)}`);
  }
  if (reply.error) throw new Error(reply.error);
  return reply.data;
}

let page = 'dashboard';
let lastFeedError = '';
let state = {};
let nextId = 0;
const pending = new Map();
function request(method, args, done) {
  const id = ++nextId;
  try {
    call(method, Object.assign({id}, args));
    pending.set(id, done);
  } catch (error) { done(null, error.message); }
}
function action(method, args) {
  notice('');
  try {
    call(method, args);
  } catch (error) {
    notice(error.message);
    return;
  }
  poll();
}
function offline() {
  return state.running ? `控制器未连接${state.error ? '：' + state.error : ''}` : '核心未运行，请先在仪表盘启动核心。';
}
function navigate(name) {
  page = name;
  each('.page', item => item.classList.toggle('hidden', item.id !== name));
  each('[data-page]', item => {
    const active = item.getAttribute('data-page') === name;
    item.classList.toggle('active', active);
    if (active) text('title', item.querySelector('span').textContent);
  });
  loadPage();
}
function loadPage() {
  if (page === 'profiles') renderProfiles();
  if (page === 'dashboard' || page === 'proxies') {
    renderGroups();
    if (state.pid) loadGroups();
  }
  if (page === 'rules') loadRules();
  if (page === 'tools') {
    logTail();
    renderVersion();
    if (state.pid) request('version', {}, (version, error) => {
      if (error) notice(`读取核心版本失败：${error}`);
      renderVersion(error ? `读取失败：${error}` : version);
    });
  }
}

function renderStatus() {
  const busy = state.running || state.checking;
  const status = state.checking ? '正在校验配置' : state.running ? '核心运行中' : '核心已停止';
  text('coreState', status);
  text('connection', state.pid ? '已连接' : '未连接');
  el('connection').classList.toggle('active', !!state.pid);
  text('current', state.error || state.profile || '请到配置页导入订阅或本地文件');
  text('core', state.checking ? '取消校验' : state.running ? '停止核心' : '启动核心');
  el('core').disabled = state.importing;
  text('modeLabel', state.switching ? '正在确认模式…' : '代理模式');
  each('[data-mode]', item => {
    item.disabled = !state.pid || state.switching;
    item.classList.toggle('active', !!state.pid && state.mode === item.getAttribute('data-mode'));
  });
  const traffic = state.traffic || {};
  for (const dir of ['up', 'down']) {
    const total = traffic[dir + 'Total'];
    text(dir, Number.isFinite(traffic[dir]) ? bytes(traffic[dir]) + '/s' : '未连接');
    text(dir + 'Total', '累计 ' + (Number.isFinite(total) ? bytes(total) : '—'));
  }
  text('memory', bytes(state.memory && state.memory.inuse));
  text('proxyState', '系统代理 · ' + (state.restoring ? '待恢复' : state.proxy ? '已开启' : '已关闭'));
  text('systemProxy', state.restoring ? '重试恢复' : state.proxy ? '关闭系统代理' : '开启系统代理');
  el('systemProxy').disabled = !state.running && !state.proxy && !state.restoring;
  el('systemProxy').classList.toggle('active', state.proxy);
  text('profileHint', busy ? '停止核心后可导入或切换配置。' : state.importing ? '正在下载订阅…' : '选中的配置将在下次启动时生效。');
  for (const id of ['url', 'subscribe', 'file']) el(id).disabled = busy || state.importing;
  for (const id of ['reloadRules', 'sort', 'search']) el(id).disabled = !state.pid;
}

function renderProfiles() {
  const list = el('files');
  list.textContent = '';
  let files;
  try {
    files = call('profiles');
  } catch (error) {
    notice(`读取配置列表失败：${error.message}`);
    add(list, 'div', 'empty', `读取配置列表失败：${error.message}`);
    return;
  }
  if (!files.length) add(list, 'div', 'empty', '尚未导入配置');
  for (const name of files) {
    const row = add(list, 'div', 'row item');
    add(row, 'div', 'grow name', name);
    const current = name === state.profile;
    const pick = button(row, current ? '已选择' : '使用', () => action('useProfile', {name}), current ? 'active' : '');
    pick.disabled = current || state.running || state.checking || state.importing;
  }
}

let groups = [];
let groupsBusy = false;
let groupError = '';
let selecting = '';
let sorted = false;
const expanded = new Set();
const limits = new Map();
const delays = new Map();
const testing = new Set();
const testingGroups = new Set();

function loadGroups() {
  if (groupsBusy || selecting || !state.pid) return;
  groupsBusy = true;
  groupError = '';
  renderGroups();
  request('groups', {}, (data, error) => {
    groupsBusy = false;
    if (error) {
      groupError = error;
      notice(`读取代理组失败：${error}`);
      renderGroups();
      return;
    }
    groups = data;
    groupError = '';
    renderGroups();
    if (page === 'proxies' && groups.length) {
      request('histories', {}, (history, why) => {
        if (why) { notice(`读取延迟历史失败：${why}`); return; }
        for (const name of Object.keys(history)) delays.set(name, history[name]);
        renderGroups();
      });
    }
  });
}
function select(group, name) {
  if (!group.selectable || selecting || groupsBusy || group.now === name) return;
  selecting = group.name;
  notice('');
  renderGroups();
  request('select', {group: group.name, name}, (data, error) => {
    selecting = '';
    if (error) { notice(`切换节点「${group.name}」→「${name}」失败：${error}`); loadGroups(); }
    else { groups = data; renderGroups(); }
  });
}
function probe(group, name) {
  const whole = name === undefined;
  const names = whole ? group.all : [name];
  if (names.some(key => testing.has(key))) return;
  if (whole) testingGroups.add(group.name);
  for (const key of names) testing.add(key);
  notice('');
  renderGroups();
  const args = {name: whole ? group.name : name};
  if (group.testUrl) args.testUrl = group.testUrl;
  if (group.expectedStatus) args.expectedStatus = group.expectedStatus;
  if (whole) args.count = names.length;
  request(whole ? 'groupDelay' : 'delay', args, (data, error) => {
    if (whole) testingGroups.delete(group.name);
    for (const key of names) testing.delete(key);
    if (error) {
      const code = /\bHTTP (\d{3})\b/.exec(error)?.[1];
      if (code === '504') for (const key of names) delays.set(key, null);
      if (code === '503') for (const key of names) delays.delete(key);
      // Always show why a probe failed, single-node 504 included.
      notice(`${whole ? `整组测速「${group.name}」` : `测速节点「${name}」`}失败：${error}`);
    } else if (whole) {
      for (const [key, result] of groupDelays(names, data)) delays.set(key, result);
    } else delays.set(name, measuredDelay(data));
    renderGroups();
    if (whole && !error) loadGroups();
  });
}
function renderMembers(card, group) {
  const names = sorted ? byDelay(group.all, delays) : group.all;
  const limit = limits.get(group.name) || 60;
  let row;
  for (const [i, name] of names.slice(0, limit).entries()) {
    if (i % 2 === 0) row = add(card, 'div', 'row item');
    const selected = group.now === name;
    const member = add(row, 'div', 'grow member row' + (selected ? ' selected' : ''));
    const label = (selected ? '✓ ' : '') + name;
    const title = group.selectable ? button(member, label, () => select(group, name), 'grow name')
      : add(member, 'div', 'grow name', label);
    if (group.selectable) title.disabled = !!selecting || groupsBusy;
    const busy = testing.has(name);
    const [value, color] = busy ? ['测速中', ''] : badge(delays.get(name));
    add(member, 'div', 'badge ' + color, value);
    button(member, '测速', () => probe(group, name), 'probe').disabled = busy;
  }
  if (names.length % 2 && names.length <= limit) add(row, 'div', 'grow');
  if (names.length > limit) button(card, `显示更多 · 剩余 ${names.length - limit}`, () => {
    limits.set(group.name, limit + 60);
    renderGroups();
  }, 'item');
}
function visibleGroups() {
  return groups.filter(group => !group.hidden
    || (group.name === 'GLOBAL' && state.mode === 'global'));
}
function renderGroups() {
  if (page !== 'proxies' && page !== 'dashboard') return;
  const dashboard = page === 'dashboard';
  const list = el(dashboard ? 'summary' : 'groups');
  list.textContent = '';
  const visible = visibleGroups();
  text('groupCount', groupsBusy ? '正在读取代理组…' : groupError ? '代理组读取失败' : `${visible.length} 个代理组`);
  el('reloadGroups').disabled = !state.pid || groupsBusy || !!selecting;
  if (!state.pid || !visible.length) {
    add(list, 'div', 'empty', !state.pid ? offline() : groupsBusy ? '加载中…' : groupError || '此配置没有可见代理组');
    return;
  }
  for (const group of dashboard ? visible.slice(0, 4) : visible) {
    if (dashboard) {
      const row = add(list, 'div', 'row item');
      add(row, 'div', 'grow name', group.name);
      add(row, 'div', 'name muted', group.now || '—');
      continue;
    }
    const card = add(list, 'div', 'card group');
    const row = add(card, 'div', 'row');
    const open = expanded.has(group.name);
    const head = button(row, '', () => {
      if (open) expanded.delete(group.name); else expanded.add(group.name);
      renderGroups();
    }, 'groupHead');
    add(head, 'strong', 'name', `${open ? '−' : '+'}  ${group.name}`);
    const now = selecting === group.name ? '正在确认…' : group.now || '—';
    add(head, 'div', 'muted name', `${group.type}${group.selectable ? '' : ' · 自动'}${group.fixed ? ` · 已固定 ${group.fixed}` : ''} · ${group.all.length} 个成员 · 当前：${now}`);
    const busy = testingGroups.has(group.name);
    button(row, busy ? '测速中…' : '整组测速', () => probe(group)).disabled =
      busy || !group.all.length || group.all.some(name => testing.has(name));
    if (open) renderMembers(card, group);
  }
}

let rules = [];
let filtered = [];
let rulePage = 0;
let loadingRules = false;
const pageSize = 60;
function loadRules() {
  if (loadingRules) return;
  if (!state.pid) { renderRules(offline()); return; }
  loadingRules = true;
  rules = filtered = [];
  renderRules('正在读取规则…');
  request('rules', {}, (data, error) => {
    loadingRules = false;
    if (error) { notice(`读取规则失败：${error}`); renderRules(error); return; }
    rules = data.filter(rule => rule && typeof rule.type === 'string');
    search();
  });
}
function search() {
  const needle = (el('search').value || '').trim().toLowerCase();
  filtered = needle ? rules.filter(rule => [rule.index, rule.type, rule.payload, rule.proxy]
    .some(field => String(field ?? '').toLowerCase().includes(needle))) : rules;
  rulePage = 0;
  renderRules();
}
function renderRules(message) {
  const start = rulePage * pageSize;
  const rows = filtered.slice(start, start + pageSize);
  const list = el('ruleList');
  list.textContent = '';
  el('prev').disabled = !rulePage || !rows.length;
  el('next').disabled = start + rows.length >= filtered.length;
  text('ruleCount', rows.length ? `只读 · ${start + 1}–${start + rows.length} / ${filtered.length}` : '只读');
  if (!rows.length) add(list, 'div', 'empty', message || '没有匹配的规则');
  for (const rule of rows) {
    const row = add(list, 'div', 'row rule');
    add(row, 'div', 'index', String(rule.index ?? '—'));
    const detail = add(row, 'div', 'detail');
    add(detail, 'div', '', rule.payload || rule.type);
    add(detail, 'div', 'muted', `${rule.type} · 命中 ${rule.extra?.hitCount ?? '—'}`);
    add(row, 'div', 'grow target', rule.proxy || '—');
  }
}

let version;
function renderVersion(core) {
  text('versions', `FlClash32 ${version}   ·   Concord ${core || (state.pid ? '读取中…' : '未连接')}`);
}
function logTail() {
  let logs;
  try {
    logs = call('logTail') || '暂无核心日志';
  } catch (error) {
    logs = `读取日志失败：${error.message}`;
  }
  if (logs === el('logs').textContent) return;
  text('logs', logs);
  el('logs').scrollTo(0, el('logs').scrollHeight);
}
function poll() {
  const previous = state;
  state = call('poll');
  if (state.running && !state.pid) state.pid = previous.pid;
  const events = state.events || [];
  delete state.events;
  if (state.notice) notice(state.notice);
  const feedError = [state.feedErrors?.traffic && `流量 ${state.feedErrors.traffic}`,
    state.feedErrors?.memory && `内存 ${state.feedErrors.memory}`].filter(Boolean).join('；');
  if (feedError && feedError !== lastFeedError) notice(`实时数据读取失败：${feedError}`);
  lastFeedError = feedError;
  if (JSON.stringify(state) !== JSON.stringify(previous)) renderStatus();
  const changedCore = state.pid !== previous.pid;
  if (previous.pid && changedCore) {
    pending.clear();
    groups = rules = filtered = [];
    expanded.clear(); limits.clear(); delays.clear(); testing.clear(); testingGroups.clear();
    groupsBusy = loadingRules = false;
    selecting = groupError = '';
  }
  if (changedCore || (!state.pid && state.running !== previous.running)) {
    loadPage();
  } else if (page === 'profiles' && ['profile', 'importing', 'checking', 'running'].some(k => previous[k] !== state[k])) {
    renderProfiles();
  }
  if (previous.mode !== state.mode) renderGroups();
  for (const event of events) {
    const done = pending.get(event.id);
    pending.delete(event.id);
    if (done) done(event.data, event.error);
  }
}

document.ready = function() {
  const init = call('init');
  version = init.version;
  el('url').value = init.url;
  each('[data-page]', item => listen(item, 'click', () => navigate(item.getAttribute('data-page'))));
  each('[data-mode]', item => listen(item, 'click', () => action('setMode', {mode: item.getAttribute('data-mode')})));
  const click = (id, fn) => listen(el(id), 'click', fn);
  click('core', () => action('toggleCore'));
  click('dismiss', dismissNotice);
  click('showProxies', () => navigate('proxies'));
  click('subscribe', () => action('importUrl', {url: el('url').value}));
  click('file', () => { action('importFile'); renderProfiles(); });
  click('reloadProfiles', renderProfiles);
  click('systemProxy', () => action('toggleProxy'));
  click('folder', () => action('openProfiles'));
  click('reloadGroups', loadGroups);
  click('sort', () => {
    sorted = !sorted;
    el('sort').classList.toggle('active', sorted);
    text('sort', sorted ? '✓ 按延迟排序' : '按延迟排序');
    renderGroups();
  });
  click('reloadRules', loadRules);
  listen(el('search'), 'input', search);
  click('prev', () => { rulePage--; renderRules(); });
  click('next', () => { rulePage++; renderRules(); });
  poll();
  setInterval(() => {
    try { poll(); } catch (error) { notice(error.message); }
  }, 300);
  setInterval(() => { if (page === 'tools') logTail(); }, 1000);
  setInterval(() => { if (page === 'dashboard' && state.pid) loadGroups(); }, 8000);
  call('ready');
};
