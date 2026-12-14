const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { runInNewContext } = require('node:vm');

const source = readFileSync(join(__dirname, 'dist/app.js'), 'utf8');

// Run the shipped handlers. Drive refresh explicitly so no timers, network or
// real credentials are needed. Only the fields used by the window are stubbed.
async function openWindow(overrides = {}) {
  function element() {
    return {
      style: {}, children: [], value: '', textContent: '',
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
    document: { getElementById: $, querySelectorAll: () => [], createElement: element },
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

test('a failed save keeps the draft for retry and explicit reload clears it', async () => {
  const { $, edit, refresh } = await openWindow({
    save_provider() { throw Error('rejected'); },
  });
  edit('baseUrl', 'https://gateway.test/v1');
  edit('key', 'fixture');
  await $('fetch').onclick();
  await $('save').onclick();
  await refresh();
  assert.match($('fetchMsg').textContent, /rejected/);
  assert.equal($('save').disabled, false);
  assert.equal($('baseUrl').value, 'https://gateway.test/v1');
  await $('reloadConfig').onclick();
  assert.equal($('baseUrl').value, 'https://saved.test/v1');
  assert.equal($('key').value, '');
  assert.equal($('save').disabled, true);
});
