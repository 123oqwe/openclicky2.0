const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { runInNewContext } = require('node:vm');

const source = readFileSync(join(__dirname, 'dist/app.js'), 'utf8');

// Run the shipped handlers. Drive refresh explicitly so no timers, network or
// real credentials are needed. Only the fields used by the window are stubbed.
async function openWindow(overrides = {}) {
  function element(tag) {
    return {
      tag, style: {}, dataset: {}, children: [], value: '', label: '',
      set textContent(value) { this.label = value; this.children = []; },
      get textContent() { return this.label + this.children.map(c => c.textContent).join(''); },
      get innerText() {
        return this.label + this.children.filter(c => !c.hidden).map(c => c.innerText ?? c.textContent).join('');
      },
      get firstElementChild() { return this.children[0]; },
      insertBefore(item) { this.children.push(item); },
      addEventListener() {},
      setAttribute(name, value) { this[name] = value; },
      prepend(item) {
        this.children.unshift(item);
        item.remove = () => { this.children = this.children.filter(child => child !== item); };
      },
      append(...items) { this.children.push(...items); },
      add(option) { this.value = option.value; },
    };
  }
  const nodes = {};
  function $(id) {
    if (id.startsWith('approval-')) return $('approvals').children.find(n => n.id === id) ?? null;
    return nodes[id] ??= element();
  }
  const listeners = {};
  function listen(name, handler) { listeners[name] = handler; }
  const calls = [];
  const replies = {
    ui_strings: () => ({ request_to: '{kind} @ {base}' }),
    app_state: () => ({
      kind: 'compatible', base_url: 'https://saved.test/v1',
      default_base_url: 'https://default.test/v1', issues: [],
    }),
    permissions: () => ({ screen_recording: true, accessibility: true, microphone: 'granted' }),
    usage: () => ({ daily_used: 0, percent: 0 }),
    memory_report: () => ({}), suggestions: () => [], routines: () => [], tasks: () => [],
    list_models: () => ['vision'], ...overrides,
  };
  const invoke = async (cmd, args) => {
    calls.push([cmd, args]);
    return replies[cmd]?.(args);
  };
  const context = {
    window: { __TAURI__: { core: { invoke }, event: { listen } } },
    document: {
      getElementById: $, querySelectorAll: () => [], createElement: element,
      createTextNode: textContent => ({ textContent }),
    },
    Option: class { constructor(label, value) { this.value = value; } },
    Date: { now: () => 1000 },
    setInterval() {},
  };
  const refresh = await runInNewContext(`(async () => { "use strict";\n${source}\nreturn refresh; })()`, context);
  await new Promise(resolve => setImmediate(resolve));
  function edit(id, value) {
    $(id).value = value;
    $(id).oninput?.();
  }
  return { $, edit, refresh, calls, listeners };
}

test('opening settings waits for app_state to supply the saved address', async () => {
  let ready;
  const { $ } = await openWindow({
    app_state: () => new Promise(resolve => { ready = resolve; }),
  });
  assert.equal($('openSettings').disabled, true);
  ready({ kind: 'compatible', base_url: 'https://saved.test/v1', issues: [] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal($('openSettings').disabled, false);
  assert.equal($('baseUrl').value, 'https://saved.test/v1');
});

test('a list with several models requires a deliberate choice', async () => {
  const { $, calls } = await openWindow({ list_models: () => ['audio', 'vision'] });
  await $('fetch').onclick();
  assert.equal($('save').disabled, true);
  $('models').value = 'vision';
  $('models').onchange();
  assert.equal($('save').disabled, false);
  await $('save').onclick();
  assert.equal(calls.find(([cmd]) => cmd === 'save_provider')[1].model, 'vision');
});

test('the chosen address survives a refresh between listing and saving', async () => {
  const { $, edit, refresh, calls } = await openWindow();
  const address = 'https://gateway.test/v1';
  assert.equal($('baseUrl').value, 'https://saved.test/v1');
  edit('baseUrl', address);
  edit('key', 'fixture');
  await $('fetch').onclick();
  await refresh();
  assert.equal($('baseUrl').value, address);
  assert.equal($('targetNow').textContent, 'compatible @ ' + address);
  assert.equal($('save').disabled, false);
  await $('save').onclick();
  assert.equal(calls.find(([cmd]) => cmd === 'list_models')[1].baseUrl, address);
  const saved = calls.find(([cmd]) => cmd === 'save_provider')[1];
  assert.equal(saved.baseUrl, address);
  assert.equal(saved.model, 'vision');
  assert.equal($('key').value, '');
});

test('an edited form discards late model lists and invalidates earlier choices', async () => {
  let finish;
  const { $, edit } = await openWindow({
    list_models: () => new Promise(resolve => { finish = resolve; }),
  });
  const pending = $('fetch').onclick();
  edit('baseUrl', '');
  assert.equal($('targetNow').textContent, 'compatible @ https://default.test/v1');
  finish(['stale']);
  await pending;
  assert.equal($('save').disabled, true);
  const retry = $('fetch').onclick();
  finish(['fresh']);
  await retry;
  assert.equal($('save').disabled, false);
  edit('key', 'replacement');
  assert.equal($('save').disabled, true);
  assert.equal($('models').disabled, true);
});

test('a failed save keeps the draft until explicit reload', async () => {
  const { $, edit, refresh } = await openWindow({
    save_provider() { throw Error('rejected'); },
  });
  edit('baseUrl', 'https://gateway.test/v1');
  edit('key', 'fixture');
  await $('fetch').onclick();
  await $('save').onclick();
  await refresh();
  assert.match($('fetchMsg').textContent, /rejected/);
  assert.equal($('key').value, 'fixture');
  assert.equal($('save').disabled, false);
  assert.equal($('baseUrl').value, 'https://gateway.test/v1');
  await $('reloadConfig').onclick();
  assert.equal($('baseUrl').value, 'https://saved.test/v1');
  assert.equal($('key').value, '');
  assert.equal($('save').disabled, true);
});

test('retry sends the same key and address and clears the key on success', async () => {
  let attempts = 0;
  const { $, edit, calls } = await openWindow({
    save_provider() { if (++attempts === 1) throw Error('retry'); },
  });
  edit('baseUrl', 'https://gateway.test/v1');
  edit('key', 'fixture');
  await $('fetch').onclick();
  await $('save').onclick();
  assert.equal($('key').value, 'fixture');
  await $('save').onclick();
  const saves = calls.filter(([cmd]) => cmd === 'save_provider');
  assert.equal(saves.length, 2);
  assert.equal(saves[1][1].key, 'fixture');
  assert.equal(saves[1][1].baseUrl, 'https://gateway.test/v1');
  assert.equal(saves[1][1].model, 'vision');
  assert.equal($('key').value, '');
});

test('file storage needs a click before the app retries the save', async () => {
  const { $, edit, calls, refresh } = await openWindow({
    save_provider() {
      if (!calls.some(([cmd]) => cmd === 'allow_file_store')) throw Error('E_KEY_NOT_STORED');
    },
  });
  edit('baseUrl', 'https://gateway.test/v1');
  edit('key', 'fixture');
  await $('fetch').onclick();
  await $('save').onclick();
  await refresh();
  assert.equal(calls.some(([cmd]) => cmd === 'allow_file_store'), false);
  assert.equal($('key').value, 'fixture');
  await $('keyOffer').firstElementChild.onclick();
  const actions = calls.filter(([cmd]) => cmd === 'allow_file_store' || cmd === 'save_provider');
  assert.equal(actions.map(([cmd]) => cmd).join(','), 'save_provider,allow_file_store,save_provider');
  for (const [, settings] of [actions[0], actions[2]]) {
    assert.equal(settings.model, 'vision');
    assert.equal(settings.key, 'fixture');
    assert.equal(settings.baseUrl, 'https://gateway.test/v1');
  }
  assert.equal($('key').value, '');
});

function descendants(node) {
  return [node, ...(node.children || []).flatMap(descendants)];
}

for (const [label, command] of [
  ['Approve', 'approve_task'], ['Deny', 'deny_task'], ['Cancel', 'cancel_task'],
]) {
  test(`a polled task can be acted on with ${label}`, async () => {
    const approval = { kind: 'approval', step: 2, tool: 'fs_write', summary: 'notes.txt' };
    const waiting = command !== 'cancel_task';
    const { $, refresh, calls } = await openWindow({
      ui_strings: () => ({ approve: 'Approve', deny: 'Deny', cancel: 'Cancel', details: 'Details' }),
      tasks: () => [{
        id: 'a', name: 'Write', state: waiting ? 'waiting_approval' : 'running',
        pending: waiting ? approval : null,
      }],
    });
    assert.equal($('answer').textContent, '');
    await refresh();
    const buttons = descendants($('tasks')).filter(n => n.tag === 'button');
    assert.ok(buttons.some(n => n.textContent === 'Details'));
    if (waiting) {
      assert.match($('tasks').textContent, /notes\.txt/);
    } else {
      assert.equal(buttons.some(n => ['Approve', 'Deny'].includes(n.textContent)), false);
    }
    await buttons.find(n => n.textContent === label).onclick();
    const args = calls.find(([cmd]) => cmd === command)[1];
    assert.equal(args.id, 'a');
    assert.equal(args.step, waiting ? 2 : undefined);
  });
}

async function openApproval(tasks = task => [task]) {
  const task = {
    id: 'a', name: 'Write', state: 'waiting_approval', waiting_since: '09:00',
    pending: { kind: 'approval', step: 3, tool: 'fs_write', risk: 'write', summary: 'notes.txt' },
  };
  const { $, listeners, refresh, calls } = await openWindow({
    ui_strings: () => ({ details: 'Details', waiting_since: 'Waiting since {since}', state: 'State {state}' }),
    tasks: () => tasks({ ...task }), task_detail: () => ({ ...task }),
  });
  listeners['app-event']({
    payload: { kind: 'ApprovalRequest', data: { id: task.id, tool: task.pending.tool, risk: 'Write' } },
  });
  await new Promise(resolve => setImmediate(resolve));
  assert.match($('approvals').textContent, /notes\.txt/);
  return { $, refresh, task, calls };
}

test('a task event from an earlier state cannot replace a newer result', async () => {
  const task = { id: 'a', name: 'Write', state: 'canceled', result: 'Canceled in another window' };
  const { $, listeners, refresh } = await openWindow({ tasks: () => [{ ...task }] });
  await refresh();
  assert.match($('tasks').innerText, /Canceled in another window/);
  listeners['app-event']({
    payload: { kind: 'TaskUpdated', data: { id: 'a', state: 'Queued', message: 'Created' } },
  });
  await new Promise(resolve => setImmediate(resolve));
  assert.match($('tasks').innerText, /Canceled in another window/);
  assert.doesNotMatch($('tasks').innerText, /Created/);
});

test('expanded Details follows the next write on the same task', async () => {
  const { $, refresh, task, calls } = await openApproval();
  assert.doesNotMatch($('tasks').innerText, /Waiting since/);
  await descendants($('tasks')).find(n => n.tag === 'button' && n.textContent === 'Details').onclick();
  assert.match($('tasks').innerText, /Waiting since 09:00.*\nnotes\.txt/);

  task.pending = { ...task.pending, summary: 'draft.txt' };
  task.waiting_since = '09:05';
  await refresh();
  assert.match($('tasks').innerText, /Waiting since 09:05.*\ndraft\.txt/);
  assert.doesNotMatch($('tasks').innerText, /notes\.txt|09:00/);
  assert.equal(calls.some(([cmd]) => cmd === 'task_detail'), false);
});

test('Details opens on the latest poll and drops the pending write on cancellation', async () => {
  const { $, refresh, task } = await openApproval();
  task.waiting_since = '09:05';
  await refresh();
  await descendants($('tasks')).find(n => n.tag === 'button' && n.textContent === 'Details').onclick();
  assert.match($('tasks').innerText, /Waiting since 09:05/);

  task.state = 'canceled';
  task.pending = null;
  task.waiting_since = null;
  await refresh();
  assert.match($('tasks').innerText, /State canceled/);
  assert.doesNotMatch($('tasks').innerText, /Waiting since|notes\.txt/);
});

test('both approval cards show the next write when a poll misses the running state', async () => {
  const { $, refresh, task } = await openApproval();
  assert.match($('tasks').textContent, /notes\.txt/);
  task.pending = { ...task.pending, summary: 'draft.txt' };
  await refresh();
  assert.equal($('answer').textContent, '');
  for (const id of ['tasks', 'approvals']) {
    assert.match($(id).textContent, /draft\.txt/);
    assert.doesNotMatch($(id).textContent, /notes\.txt/);
  }
});

for (const [panel, action] of [['tasks', 'approve'], ['approvals', 'deny']]) {
  test(`${panel} sends the displayed step for ${action} when the same write repeats`, async () => {
    let delayed, finish;
    const { $, refresh, task, calls } = await openApproval(snapshot => delayed || [snapshot]);
    const click = () => descendants($(panel))
      .find(n => n.tag === 'button' && n.textContent === action).onclick();

    task.pending = { ...task.pending, step: 4 };
    delayed = new Promise(resolve => { finish = resolve; });
    const poll = refresh();
    await new Promise(resolve => setImmediate(resolve));
    await click();
    finish([task]);
    await poll;
    await click();

    const decisions = calls.filter(([cmd]) => cmd === `${action}_task`);
    assert.deepEqual(decisions.map(([, args]) => [args.id, args.step]), [['a', 3], ['a', 4]]);
  });
}

test('the first poll showing cancellation removes the approval controls', async () => {
  const { $, refresh, task } = await openApproval();
  const hasControls = () => descendants($('approvals')).some(n => n.tag === 'button');
  assert.equal(hasControls(), true);
  task.state = 'canceled';
  task.pending = null;
  await refresh();
  assert.equal($('answer').textContent, '');
  assert.match($('tasks').textContent, /canceled/);
  assert.equal(hasControls(), false);
});

test('a late poll cannot restore an approval after cancellation', async () => {
  let delay = false, finish;
  const { $, refresh, task } = await openApproval(snapshot => {
    if (!delay) return [snapshot];
    return new Promise(resolve => { finish = () => resolve([snapshot]); });
  });
  delay = true;
  const earlier = refresh();
  await new Promise(resolve => setImmediate(resolve));
  delay = false;
  task.state = 'canceled';
  task.pending = null;
  await refresh();
  assert.match($('tasks').textContent, /canceled/);

  finish();
  await earlier;
  assert.equal($('answer').textContent, '');
  assert.match($('tasks').textContent, /canceled/);
  for (const id of ['tasks', 'approvals']) {
    assert.doesNotMatch($(id).textContent, /notes\.txt|approve|deny/i);
  }
});

test('the answer survives a task poll and reaches the right question', async () => {
  let step = 5;
  const { $, refresh, calls } = await openWindow({
    ui_strings: () => ({ answer: 'Reply' }),
    tasks: () => [{
      id: 'q', state: 'waiting_user', name: 'Plan',
      pending: { kind: 'question', step, question: 'Which day?' },
    }],
  });
  assert.match($('tasks').textContent, /Which day/);
  descendants($('tasks')).find(n => n.tag === 'input').value = 'Friday';
  await refresh();
  step = 6;
  await descendants($('tasks')).find(n => n.textContent === 'Reply' && n.tag === 'button').onclick();
  const reply = calls.find(([cmd]) => cmd === 'answer_question')[1];
  assert.equal(reply.id, 'q');
  assert.equal(reply.step, 5);
  assert.equal(reply.answer, 'Friday');
  await refresh();
  assert.equal(descendants($('tasks')).find(n => n.tag === 'input').value, '');
});

test('a completed card drops an earlier permission error on refresh', async () => {
  const task = { id: 'r', name: 'Export', state: 'paused', error_code: 'permission' };
  const { $, refresh } = await openWindow({
    ui_strings: () => ({ not_finished: 'Stopped' }),
    tasks: () => [task],
  });
  assert.match($('tasks').textContent, /permission Stopped/);
  task.state = 'completed';
  task.result = 'Exported';
  await refresh();
  assert.match($('tasks').textContent, /Exported/);
  assert.doesNotMatch($('tasks').textContent, /permission|Stopped/);
});

test('a text answer can finish without evidence of a file', async () => {
  const { $ } = await openWindow({
    ui_strings: () => ({ not_finished: 'Stopped', task_unverified: 'Result unverified' }),
    tasks: () => [{
      id: 'c', name: 'Summarize', state: 'completed_unverified',
      result: 'Summary ready', error_code: 'no_evidence',
    }],
  });
  assert.match($('tasks').textContent, /Summary ready/);
  assert.doesNotMatch($('tasks').textContent, /Stopped/);
  assert.match($('tasks').textContent, /Result unverified/);
});

test('a failed task shows its code without breaking refresh', async () => {
  const { $ } = await openWindow({
    ui_strings: () => ({ not_finished: 'Stopped' }),
    tasks: () => [{ id: 'f', name: 'List', state: 'failed', error_code: 'E_AUTH' }],
  });
  assert.match($('tasks').textContent, /E_AUTH Stopped/);
  assert.equal($('answer').textContent, '');
});

test('a suggestion chip fills the goal box instead of dispatching', async () => {
  const { $, calls } = await openWindow({
    suggestions: () => [{ name: '整理截图', goal: '把截图整理成清单' }],
  });
  const chip = descendants($('chips')).find(n => n.tag === 'button');
  assert.equal(chip.textContent, '整理截图');
  await chip.onclick();
  assert.equal($('goal').value, '把截图整理成清单');
  assert.equal(
    calls.filter(([cmd]) => cmd === 'create_task').length,
    0,
    'a chip fills the box; the person still decides to dispatch',
  );
});

test('the poll does not rebuild the chips under a click', async () => {
  const { $, refresh } = await openWindow({
    suggestions: () => [{ name: '整理截图', goal: '把截图整理成清单' }],
  });
  const chip = () => descendants($('chips')).find(n => n.tag === 'button');
  const first = chip();
  assert.equal(first.textContent, '整理截图');
  await refresh();
  await refresh();
  assert.equal(
    chip(),
    first,
    'a chip that is replaced by the two-second poll loses the click that was landing on it',
  );
});

test('the wipe asks twice and only the second click confirms', async () => {
  const { $, calls } = await openWindow({
    wipe_all_data: () => ({ all_ok: true, remaining: [], steps: [{ step: '1/8 rows', ok: true, detail: '' }] }),
  });
  await $('wipe').onclick();
  assert.equal(calls.filter(([cmd]) => cmd === 'wipe_all_data').length, 0);
  await $('wipe').onclick();
  const wipes = calls.filter(([cmd]) => cmd === 'wipe_all_data');
  assert.equal(wipes.length, 1);
  assert.equal(wipes[0][1].confirmed, true);
});

test('a wipe that failed shows each step and what is still on disk', async () => {
  const { $ } = await openWindow({
    ui_strings: () => ({ wipe_done: 'Deleted' }),
    wipe_all_data: () => ({
      all_ok: false,
      remaining: ['/tmp/workspace'],
      steps: [
        { step: '1/8 sqlite rows and handle', ok: true, detail: '' },
        { step: '3/8 workspace and task artifacts', ok: false, detail: 'busy' },
      ],
    }),
  });
  await $('wipe').onclick();
  await $('wipe').onclick();
  assert.match($('wipeSteps').textContent, /ok\s+1\/8 sqlite rows and handle/);
  assert.match($('wipeSteps').textContent, /FAIL 3\/8 workspace and task artifacts/);
  assert.match($('wipeMsg').textContent, /\/tmp\/workspace/);
});

test('a routine is added with its schedule and goal, and listed back', async () => {
  let rows = [];
  const { $, calls } = await openWindow({
    add_routine: (args) => {
      rows = [{ id: 'r1', name: args.goal, schedule: args.spec, goal: args.goal, enabled: true, failures: 0, paused: false, next_run: '2026-12-14 09:00' }];
      return rows;
    },
    routines: () => rows,
  });
  $('routineSpec').value = 'daily at 09:00';
  $('routineGoal').value = '看今天的邮件';
  await $('routineAdd').onclick();
  const added = calls.find(([cmd]) => cmd === 'add_routine');
  // Field by field: the arguments object comes from another VM realm, so a deep
  // equality against a local literal compares prototypes and always fails.
  assert.equal(added[1].spec, 'daily at 09:00');
  assert.equal(added[1].goal, '看今天的邮件');
  assert.match($('routineList').textContent, /2026-12-14 09:00/);
});

test('a routine can be turned off and deleted from its row', async () => {
  let rows = [{ id: 'r1', name: '早间邮件', schedule: 'daily at 09:00', goal: '看今天的邮件', enabled: true, failures: 0, paused: false, next_run: '2026-12-14 09:00' }];
  const { $, calls } = await openWindow({
    routines: () => rows,
    set_routine_enabled: (args) => {
      rows = rows.map(r => (r.id === args.id ? { ...r, enabled: args.enabled } : r));
      return rows;
    },
    delete_routine: () => {
      rows = [];
      return rows;
    },
  });
  const buttons = () => descendants($('routineList')).filter(n => n.tag === 'button');
  await buttons()[0].onclick();
  const toggle = calls.find(([cmd]) => cmd === 'set_routine_enabled');
  assert.equal(toggle[1].id, 'r1');
  assert.equal(toggle[1].enabled, false);
  await buttons()[1].onclick();
  const deleted = calls.filter(([cmd]) => cmd === 'delete_routine');
  assert.equal(deleted.length, 1);
  assert.equal(deleted[0][1].id, 'r1');
});

test('a paused routine says why it stopped', async () => {
  const { $ } = await openWindow({
    routines: () => [{ id: 'r1', name: '坏了', schedule: 'daily at 09:00', goal: '看今天的邮件', enabled: true, failures: 3, paused: true, next_run: '2026-12-14 09:00' }],
    ui_strings: () => ({ routine_paused: 'paused: three failures in a row' }),
  });
  assert.match($('routineList').textContent, /paused: three failures in a row/);
});

test('the_usage_card_says_when_no_provider_reported_tokens', async () => {
  const { $ } = await openWindow({
    ui_strings: () => ({ today_tokens_none: 'Tokens today: not reported' }),
    usage: () => ({ daily_used: 0, percent: 0, daily_limit: 10, about_questions: 10 }),
  });
  assert.match($('usage').textContent, /Tokens today: not reported/);
});

test('the_usage_card_shows_the_reported_tokens', async () => {
  const { $ } = await openWindow({
    ui_strings: () => ({ today_tokens: 'Tokens today: {input} in, {output} out' }),
    usage: () => ({ daily_used: 0, percent: 0, daily_limit: 10, about_questions: 10, input_tokens: 1200, output_tokens: 300 }),
  });
  assert.match($('usage').textContent, /Tokens today: 1200 in, 300 out/);
});

test('dictation lands in the goal box, not in the focused app', async () => {
  const { $, calls } = await openWindow({ dictate: () => ({ text: '把截图整理成清单' }) });
  await $('dictate').onclick();
  assert.equal(calls.find(([cmd]) => cmd === 'dictate')[1].seconds, 5);
  assert.equal($('goal').value, '把截图整理成清单');
});

test('the memory card refreshes after remembering and forgetting a line', async () => {
  let view = { preferences: '说话短一点', projects: '', over_budget: false };
  const { $, calls } = await openWindow({
    memory_report: () => view,
    remember: (args) => {
      view = { ...view, preferences: `${view.preferences}\n${args.text}` };
      return view;
    },
    forget: ({ needle }) => {
      const kept = view.preferences.split('\n').filter(line => !line.includes(needle));
      view = { ...view, preferences: kept.join('\n') };
      return view;
    },
  });
  assert.match($('memoryLines').textContent, /说话短一点/);
  $('rememberText').value = '喜欢表格';
  await $('remember').onclick();
  assert.equal(calls.find(([cmd]) => cmd === 'remember')[1].text, '喜欢表格');
  assert.match($('memoryLines').textContent, /喜欢表格/);

  $('forgetText').value = '短一点';
  await $('forget').onclick();
  assert.equal(calls.find(([cmd]) => cmd === 'forget')[1].needle, '短一点');
  assert.equal($('memoryLines').textContent, '喜欢表格');
  assert.equal($('forgetText').value, '');
});

test('the live answer line counts each streamed delta once and clears on the final answer', async () => {
  const { $, listeners } = await openWindow();
  listeners['app-event']({ payload: { kind: 'Delta', data: { text: '屏幕' } } });
  listeners['app-event']({ payload: { kind: 'Subtitle', data: { text: '屏幕' } } });
  listeners['app-event']({ payload: { kind: 'Delta', data: { text: '上有窗口' } } });
  listeners['app-event']({ payload: { kind: 'Subtitle', data: { text: '上有窗口' } } });
  assert.equal($('subtitle').textContent, '屏幕上有窗口');
  listeners['app-event']({ payload: { kind: 'Answer', data: { text: '屏幕上有窗口。' } } });
  assert.equal($('subtitle').textContent, '');
  assert.equal($('answer').textContent, '屏幕上有窗口。');
});

test('the usage card shows the tokens, not a quota out of units', async () => {
  const { $ } = await openWindow({
    usage: () => ({ daily_used: 14, daily_limit: 200, percent: 7, about_questions: 199, input_tokens: 1200, output_tokens: 300 }),
  });
  assert.equal($('usage').textContent, 'today_tokens');
  assert.doesNotMatch($('usage').textContent, /today_usage|about_questions/);
});
