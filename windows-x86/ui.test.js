'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const script = new vm.Script(fs.readFileSync(path.join(__dirname, 'ui/ui.js'), 'utf8'));

function ui() {
  const context = vm.createContext({document: {}});
  script.runInContext(context);
  return context;
}

test('delay thresholds distinguish missing, failed and measured probes', () => {
  const {badge} = ui();
  for (const [value, label, grade] of [
    [undefined, '-', ''], [null, '超时', ''], [-1, '超时', ''], ['100', '超时', ''],
    [0, '超时', ''], [1, '1 ms', 'fast'], [199, '199 ms', 'fast'], [200, '200 ms', 'medium'],
    [499, '499 ms', 'medium'], [500, '500 ms', 'slow'],
  ]) assert.deepEqual([...badge(value)], [label, grade]);
});

test('partial group replies replace missing delays without looking up inherited properties', () => {
  const {groupDelays} = ui();
  const members = ['UK', 'JP', 'toString', '__proto__'];
  const results = JSON.parse('{"JP":89,"__proto__":101,"other":1}');
  const delays = new Map(groupDelays(members, results));
  assert.deepEqual([...delays.values()], [null, 89, null, 101]);
  assert.deepEqual([...new Map(groupDelays(members, null)).values()], [null, null, null, null]);
  assert.deepEqual([...new Map(groupDelays(['A', 'B'], {A:0, B:-1})).values()], [null, null]);
});

test('delay sorting is stable, unmeasured and failed nodes come last', () => {
  const {byDelay} = ui();
  const names = ['A', 'B', 'C', 'D', 'E', 'F'];
  const delays = new Map([['B', null], ['C', 200], ['D', 10], ['E', 10], ['F', 0]]);
  assert.deepEqual([...byDelay(names, delays)], ['D', 'E', 'C', 'A', 'B', 'F']);
  assert.equal(names.join(''), 'ABCDEF');
});

function connected() {
  const ctx = ui();
  const notices = [];
  ctx.notice = message => { if (message) notices.push(message); };
  ctx.loadPage = ctx.renderGroups = ctx.renderStatus = () => {};
  const group = {name:'choice', all:['A', 'B']};
  const delays = vm.runInContext('state = {pid:42, running:true}; page = "proxies"; delays', ctx);
  delays.set('A', 15);
  delays.set('B', 23);
  vm.runInContext('groups', ctx).push(group);
  return {ctx, group, delays, notices};
}

test('rejected group requests keep measurements, HTTP 503 clears badges, retry works', () => {
  const {ctx, group, delays, notices} = connected();
  const busy = '已有请求正在处理，请稍后再试';
  const failed = '/group/choice/delay?timeout=5000：服务暂不可用（HTTP 503）：upstream HTTP 504';
  ctx.call = () => { throw new Error(busy); };
  ctx.probe(group);
  assert.deepEqual([...delays.values()], [15, 23]);
  ctx.request = (_, args, done) => done(null, failed);
  ctx.probe(group);
  assert.equal(delays.size, 0);
  assert.deepEqual(notices, [`整组测速「choice」失败：${busy}`, `整组测速「choice」失败：${failed}`]);
  assert.equal(vm.runInContext('testing.size + testingGroups.size', ctx), 0);
  ctx.request = (_, args, done) => done({B:80});
  ctx.probe(group);
  assert.deepEqual([...delays.values()], [null, 80]);
});

test('a group HTTP 504 marks every member as timed out', () => {
  const {ctx, group, delays} = connected();
  ctx.request = (_, args, done) => done(null, '/group/choice/delay?timeout=5000：测速超时（HTTP 504）：all failed');
  ctx.probe(group);
  assert.deepEqual([...delays.values()], [null, null]);
  assert.equal(vm.runInContext('testing.size + testingGroups.size', ctx), 0);
});

test('single probes always report the failure reason, HTTP 504 included', () => {
  const {ctx, group, delays, notices} = connected();
  const failed = '/proxies/A/delay?timeout=5000：请求控制器超时，请稍后重试';
  ctx.request = (_, args, done) => done(null, failed);
  ctx.probe(group, 'A');
  assert.equal(delays.get('A'), 15);
  ctx.request = (_, args, done) => done(null, '/proxies/A/delay?timeout=5000：测速超时（HTTP 504）');
  ctx.probe(group, 'A');
  assert.deepEqual([...delays.values()], [null, 23]);
  assert.deepEqual(notices, [
    `测速节点「A」失败：${failed}`,
    '测速节点「A」失败：/proxies/A/delay?timeout=5000：测速超时（HTTP 504）',
  ]);
  assert.equal(vm.runInContext('testing.size', ctx), 0);
});

test('a failed first group load is not an empty result while both feeds are live', () => {
  const ctx = ui();
  const elements = {groupCount:{}, reloadGroups:{}, groups:{appendChild(item) { this.item = item; }}};
  ctx.document.getElementById = id => elements[id];
  ctx.notice = () => {};
  ctx.document.createElement = () => ({});
  ctx.renderStatus = () => {};
  const error = '/group：请求控制器超时，请稍后重试';
  const events = [[], [{id:1, error}], [{id:2, data:[]}]];
  ctx.call = method => {
    if (method === 'poll') {
      return {pid:42, running:true, traffic:{up:1, down:2}, memory:{inuse:3}, events:events.shift()};
    }
    assert.equal(method, 'groups');
  };
  vm.runInContext('page = "proxies"', ctx);
  ctx.poll();
  assert.equal(elements.reloadGroups.disabled, true);
  ctx.poll();
  assert.equal(elements.groupCount.textContent, '代理组读取失败');
  assert.equal(elements.groups.item.textContent, error);
  assert.equal(elements.reloadGroups.disabled, false);
  ctx.loadGroups();
  ctx.poll();
  assert.equal(elements.groupCount.textContent, '0 个代理组');
  assert.equal(elements.groups.item.textContent, '此配置没有可见代理组');
});

test('failed group refresh keeps the list and does not request histories', () => {
  const {ctx, group, notices} = connected();
  const calls = [];
  ctx.request = (method, args, done) => {
    calls.push(method);
    done(null, '连接失败');
  };
  ctx.loadGroups();
  assert.deepEqual(calls, ['groups']);
  assert.deepEqual(notices, ['读取代理组失败：连接失败']);
  assert.equal(vm.runInContext('groups[0]', ctx), group);
  assert.equal(vm.runInContext('groupsBusy', ctx), false);
});

test('automatic groups never send a selection and manual groups wait for controller confirmation', () => {
  const ctx = ui();
  const calls = [];
  ctx.renderGroups = ctx.notice = () => {};
  ctx.request = (...args) => calls.push(args);
  const group = {name:'choice', selectable:false, now:'A'};
  ctx.select(group, 'B');
  assert.equal(calls.length, 0);
  group.selectable = true;
  ctx.select(group, 'B');
  assert.equal(calls[0][0], 'select');
  assert.equal(group.now, 'A');
  calls[0][2]([{...group, now:'B'}]);
  assert.equal(vm.runInContext('groups[0].now', ctx), 'B');
});

test('controller polling errors leave the current core and its pending probes intact', () => {
  const {ctx, group, delays} = connected();
  const polls = [
    {pid:null, running:true, error:'请求已中断'},
    {pid:42, running:true, error:'读取响应超时'},
    {pid:42, running:true, events:[{id:1, data:99}]},
  ];
  ctx.call = method => method === 'poll' ? polls.shift() : null;
  ctx.probe(group, 'A');
  ctx.poll();
  ctx.poll();
  assert.equal(vm.runInContext('groups[0]', ctx), group);
  assert.equal(vm.runInContext('testing.has("A") && pending.has(1)', ctx), true);
  ctx.poll();
  assert.deepEqual([...delays.values()], [99, 23]);
  assert.equal(vm.runInContext('testing.size + pending.size', ctx), 0);
});

test('a core disconnect clears probes and discards a late result', () => {
  const {ctx, group} = connected();
  ctx.call = method => method === 'poll' ? {pid:null, events:[{id:1, data:99}]} : null;
  ctx.probe(group, 'A');
  assert.equal(vm.runInContext('testing.has("A")', ctx), true);
  ctx.poll();
  assert.equal(vm.runInContext('groups.length + testing.size + delays.size + pending.size', ctx), 0);
});

test('a failed first group load shows the reason in both the notice and the list', () => {
  const ctx = ui();
  const notices = [];
  ctx.notice = message => { if (message) notices.push(message); };
  ctx.renderGroups = () => {};
  vm.runInContext('state = {pid:42, running:true}; page = "proxies"', ctx);
  const error = '/group：请求控制器超时，请稍后重试（os error 10060）';
  ctx.request = (_, args, done) => done(null, error);
  ctx.loadGroups();
  assert.deepEqual(notices, [`读取代理组失败：${error}`]);
  assert.equal(vm.runInContext('groupError', ctx), error);
});

test('feed failures surface once with their reason and clear on recovery', () => {
  const ctx = ui();
  const notices = [];
  ctx.notice = message => { if (message) notices.push(message); };
  ctx.renderStatus = ctx.loadPage = () => {};
  const polls = [
    {pid:42, running:true, feedErrors:{traffic:'/traffic：控制器拒绝连接（os error 10061）'}},
    {pid:42, running:true, feedErrors:{traffic:'/traffic：控制器拒绝连接（os error 10061）'}},
    {pid:42, running:true, feedErrors:{}},
  ];
  ctx.call = method => method === 'poll' ? polls.shift() : null;
  ctx.poll(); ctx.poll(); ctx.poll();
  assert.deepEqual(notices, ['实时数据读取失败：流量 /traffic：控制器拒绝连接（os error 10061）']);
});

test('a single HTTP 503 clears only that badge instead of marking a timeout', () => {
  const {ctx, group, delays} = connected();
  ctx.request = (_, args, done) => done(null, '/proxies/A/delay?timeout=5000：服务暂不可用（HTTP 503）');
  ctx.probe(group, 'A');
  assert.equal(delays.has('A'), false);
  assert.equal(delays.get('B'), 23);
});

test('group probes send member count and group test settings, then refresh current node', () => {
  const {ctx, delays} = connected();
  const group = {
    name:'auto', all:['A', 'B', 'C'], now:'A',
    testUrl:'https://example.com/204', expectedStatus:'200-204',
  };
  const calls = [];
  ctx.request = (method, args, done) => {
    calls.push([method, args]);
    if (method === 'groupDelay') done({A:10, B:20, C:30});
    else if (method === 'groups') done([{...group, now:'B'}]);
    else if (method === 'histories') done({});
  };
  ctx.probe(group);
  assert.equal(calls[0][0], 'groupDelay');
  assert.deepEqual({...calls[0][1]}, {
    name:'auto', testUrl:'https://example.com/204', expectedStatus:'200-204', count:3,
  });
  assert.deepEqual(calls.map(([method]) => method), ['groupDelay', 'groups', 'histories']);
  assert.equal(vm.runInContext('groups[0].now', ctx), 'B');
  assert.equal(delays.get('C'), 30);
  ctx.request = (method, args, done) => {
    calls.push([method, args]);
    done(42);
  };
  ctx.probe(group, 'A');
  assert.equal(calls.at(-1)[0], 'delay');
  assert.deepEqual({...calls.at(-1)[1]}, {
    name:'A', testUrl:'https://example.com/204', expectedStatus:'200-204',
  });
});

test('fresh delay history overwrites stale badges', () => {
  const {ctx, group, delays} = connected();
  ctx.request = (method, args, done) => {
    if (method === 'groups') done([group]);
    else if (method === 'histories') done({A:99, B:null});
  };
  ctx.loadGroups();
  assert.deepEqual([...delays.values()], [99, null]);
});

test('notices queue instead of overwriting and long errors stay whole', () => {
  const ctx = ui();
  const elements = {
    message:{textContent:''},
    notice:{classList:{hidden:true, toggle(name, value) { this[name] = value; }}},
  };
  ctx.document.getElementById = id => elements[id];
  const long = '长错误'.repeat(400);
  ctx.notice(long);
  ctx.notice('第二条');
  ctx.notice('第二条');
  assert.equal(elements.message.textContent, `${long}\n（还有 1 条，关闭后继续显示）`);
  assert.equal(elements.notice.classList.hidden, false);
  ctx.dismissNotice();
  assert.equal(elements.message.textContent, '第二条');
  ctx.dismissNotice();
  assert.equal(elements.message.textContent, '');
  assert.equal(elements.notice.classList.hidden, true);
  const css = fs.readFileSync(path.join(__dirname, 'ui/ui.css'), 'utf8');
  assert.match(css, /#notice \{[^}]*max-height:[^}]*overflow-y: auto/);
  assert.match(css, /#message \{[^}]*white-space: pre-wrap/);
});

test('hidden GLOBAL is listed only in global mode, other hidden groups never are', () => {
  const ctx = ui();
  vm.runInContext(`groups = [
    {name:'GLOBAL', hidden:true}, {name:'secret', hidden:true}, {name:'choice'},
  ]; state = {mode:'rule'}`, ctx);
  assert.deepEqual([...ctx.visibleGroups()].map(group => group.name), ['choice']);
  vm.runInContext("state = {mode:'global'}", ctx);
  assert.deepEqual([...ctx.visibleGroups()].map(group => group.name), ['GLOBAL', 'choice']);
});

const source = file => fs.readFileSync(path.join(__dirname, file), 'utf8');

test('controller deadline scales, probes skip GET retry, secret is a bearer header', () => {
  const http = source('src/controller_http.rs');
  assert.match(http, /pub fn group_probe_timeout\(members: usize\)/);
  assert.match(http, /250 \* members\.min\(668\)/);
  assert.match(http, /Duration::from_secs\(180\)/);
  assert.match(http, /retry && verb == "GET" && error\.retryable\(\)/);
  assert.match(http, /pub fn set_controller_secret\(secret: Option<&str>\) -> bool/);
  assert.match(http, /Authorization: Bearer \{text\}/);
  const controller = source('src/app/controller.rs');
  assert.equal(controller.match(/get_no_retry/g).length, 2);
  assert.match(controller, /group_probe_timeout\(members\)/);
  assert.match(controller, /&url=\{\}.*segment\(url\)/s);
  assert.match(controller, /&expected=\{\}.*segment\(status\)/s);
  const bridge = source('src/app/bridge.rs');
  assert.match(bridge, /args\["count"\]\.as_u64\(\)\.unwrap_or\(1\)\.clamp\(1, 1000\)/);
});

test('protocol keeps fixed-selectable and GLOBAL groups with test settings', () => {
  const protocol = source('src/protocol.rs');
  assert.match(protocol, /\["selector", "urltest", "fallback"\]/);
  assert.doesNotMatch(protocol, /eq_ignore_ascii_case\("fixed"\)/);
  assert.match(protocol, /hidden && name != "GLOBAL"/);
  assert.match(protocol, /"testUrl": group\["testUrl"\]/);
  assert.match(protocol, /"expectedStatus": expected/);
});

test('mode readback, feed logging and pending cap do not misreport failures', () => {
  const controller = source('src/app/controller.rs');
  assert.match(controller, /\(Some\(mode\), Err\(why\)\) => \(Ok\(mode\), Some\(/);
  assert.match(controller, /record_error\("模式切换", &warning\)/);
  assert.match(controller, /fn feed_log_due/);
  assert.match(controller, /Duration::from_secs\(60\)/);
  assert.match(controller, /log_disconnect\(path, "连接已断开，正在重试"\)/);
  assert.match(controller, /record_error\(&format!\("实时数据 \{path\}"\), why\)/);
  const bridge = source('src/app/bridge.rs');
  assert.match(bridge, /const MAX_PENDING: usize = 24;/);
  assert.doesNotMatch(bridge, /pending\.len\(\) >= 6/);
});
