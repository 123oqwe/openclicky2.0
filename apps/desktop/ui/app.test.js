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
      tag, style: {}, children: [], value: '', label: '',
      set textContent(value) { this.label = value; this.children = []; },
      get textContent() { return this.label + this.children.map(c => c.textContent).join(''); },
      get firstElementChild() { return this.children[0]; },
      insertBefore(item) { this.children.push(item); },
      addEventListener() {}, setAttribute() {},
      append(...items) { this.children.push(...items); },
      add(option) { this.value = option.value; },
    };
  }
  const nodes = {};
  const $ = id => nodes[id] ??= element();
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
    window: { __TAURI__: { core: { invoke }, event: { listen() {} } } },
    document: {
      getElementById: $, querySelectorAll: () => [], createElement: element,
      createTextNode: textContent => ({ textContent }),
    },
    Option: class { constructor(label, value) { this.value = value; } },
    setInterval() {},
  };
  const refresh = await runInNewContext(`(async () => { "use strict";\n${source}\nreturn refresh; })()`, context);
  await new Promise(resolve => setImmediate(resolve));
  function edit(id, value) {
    $(id).value = value;
    $(id).oninput?.();
  }
  return { $, edit, refresh, calls };
}

test('opening settings waits for the initial address, even if permissions are slow', async () => {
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

function descendants(node) {
  return [node, ...(node.children || []).flatMap(descendants)];
}

for (const [label, command] of [
  ['Approve', 'approve_task'], ['Deny', 'deny_task'], ['Cancel', 'cancel_task'],
]) {
  test(`a polled task can be acted on with ${label}`, async () => {
    const approval = { kind: 'approval', tool: 'fs_write', summary: 'notes.txt' };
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
    assert.equal(calls.find(([cmd]) => cmd === command)[1].id, 'a');
  });
}

test('the answer survives a task poll and reaches the right question', async () => {
  const { $, refresh, calls } = await openWindow({
    ui_strings: () => ({ answer: 'Reply' }),
    tasks: () => [{
      id: 'q', state: 'waiting_user', name: 'Plan',
      pending: { kind: 'question', question: 'Which day?' },
    }],
  });
  assert.match($('tasks').textContent, /Which day/);
  descendants($('tasks')).find(n => n.tag === 'input').value = 'Friday';
  await refresh();
  await descendants($('tasks')).find(n => n.textContent === 'Reply' && n.tag === 'button').onclick();
  const reply = calls.find(([cmd]) => cmd === 'answer_question')[1];
  assert.equal(reply.id, 'q');
  assert.equal(reply.answer, 'Friday');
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
