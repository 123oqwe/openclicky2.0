const T = window.__TAURI__;
    const invoke = T.core.invoke;

    // Labels live in Rust so one switch covers the window and the error messages. The
    // HTML ships with its Chinese text as the first paint; this replaces every tagged
    // node once the table arrives.
    let L = {};
    async function loadStrings() {
      try {
        L = await invoke('ui_strings');
      } catch (e) {
        L = {};
      }
      for (const node of document.querySelectorAll('[data-i18n]')) {
        const key = node.getAttribute('data-i18n');
        if (L[key]) node.textContent = L[key];
      }
      for (const node of document.querySelectorAll('[data-i18n-placeholder]')) {
        const key = node.getAttribute('data-i18n-placeholder');
        if (L[key]) node.setAttribute('placeholder', L[key]);
      }
    }
    // `t('found_models', { n: 3 })` fills {n}. Placeholders are part of the table, so the
    // two languages are checked against each other in Rust rather than by eye here.
    const t = (key, values, fallback) => {
      const text = L[key];
      if (!text) return fallback === undefined ? key : fallback;
      if (!values) return text;
      return text.replace(/\{([a-z_]+)\}/gi, (m, name) =>
        Object.prototype.hasOwnProperty.call(values, name) ? String(values[name]) : m);
    };
    const listen = T.event.listen;
    const $ = (id) => document.getElementById(id);

    // Every node is built with createElement/textContent. Model output, tool
    // arguments and error text never reach the DOM as markup.
    function el(tag, opts = {}, ...kids) {
      const node = document.createElement(tag);
      if (opts.class) node.className = opts.class;
      if (opts.text !== undefined) node.textContent = String(opts.text);
      for (const [k, v] of Object.entries(opts.attrs || {})) node.setAttribute(k, v);
      for (const kid of kids) if (kid) node.append(kid);
      return node;
    }

    function act(label, fn) {
      const b = el('button', { text: label });
      b.onclick = async () => {
        b.disabled = true;
        try { await fn(); } catch (e) { showError(e); }
        b.disabled = false;
        refresh();
      };
      return b;
    }

    function showError(e) {
      const box = $('answer');
      box.textContent = '';
      box.append(el('span', { class: 'err', text: String(e) }));
    }

    function notice(p) {
      const host = $('notices');
      const line = el('div', { class: 'notice' });
      line.append(el('code', { text: (p && p.code) || 'notice' }));
      line.append(document.createTextNode(' '));
      line.append(el('span', { text: (p && p.message) || '' }));
      host.prepend(line);
      while (host.childElementCount > 5) host.lastElementChild.remove();
    }

    // 每 2 秒的轮询会在指针底下重建列表，所以内容没变就不重画。
    let lastIssuesKey = null;
    function renderIssues(issues) {
      const list = issues || [];
      const key = list.join('\u0000');
      if (key === lastIssuesKey) return;
      lastIssuesKey = key;
      const host = $('issueItems');
      host.textContent = '';
      for (const text of list) host.append(el('li', { text }));
      $('issues').hidden = list.length === 0;
    }

    function setState(name) {
      // `app_state` reports `as_str()` and the State event reports the serde
      // name; normalize so both paths show the same word.
      const key = String(name).toLowerCase();
      $('state').textContent = key;
      $('state').className = 'pill' + (key === 'listening' ? ' rec' : '');
    }

    function appendSubtitle(text) {
      if (!text) return;
      $('subtitle').textContent += text;
    }

    // ── 任务卡：每个 id 只建一次，之后就地打补丁 ───────────────────────
    // Rebuilding the list on every 2s poll cleared the host, so the section
    // scroll jumped back to the top and any open 详情 collapsed. Cards are now
    // created once per id and patched in place; the host is never emptied.
    const lastMsg = new Map();   // id -> 最近一条 TaskUpdated.message
    const expanded = new Set();  // 详情 打开着的任务
    const cards = new Map();     // id -> { node, parts, pendingSig, actionsSig }
    const LIVE = ['running', 'queued', 'waiting_user', 'waiting_approval'];
    const PILL = {
      waiting_approval: 'warn',
      waiting_user: 'warn',
      failed: 'bad',
      paused: 'bad',
      canceled: 'rec',
    };

    function pendingBlock(task) {
      const p = task.pending;
      const box = el('div', { class: 'pending' });
      if (p.kind === 'approval') {
        box.append(el('div', { class: 'muted', text: t('approval_hint') }));
        box.append(el('div', { text: t('tool_risk', { tool: p.tool || '?', risk: p.risk || '?' }) }));
        if (p.summary) box.append(el('pre', { class: 'args', text: p.summary }));
        box.append(el('div', {
          class: 'muted',
          text: p.undoable ? t('undoable') : t('not_undoable'),
        }));
        const row = el('div', { class: 'row' });
        row.append(act(t('approve'), () => invoke('approve_task', { id: task.id })));
        row.append(act(t('deny'), () => invoke('deny_task', { id: task.id })));
        box.append(row);
      } else {
        box.append(el('div', { class: 'muted', text: t('waiting_answer') }));
        box.append(el('div', { text: p.question || '' }));
        const input = el('input', { attrs: { placeholder: t('answer_here') } });
        const row = el('div', { class: 'row' });
        row.append(input);
        row.append(act(t('answer'), () => invoke('answer_question', { id: task.id, answer: input.value })));
        box.append(row);
      }
      return box;
    }

    async function loadDetail(id, host) {
      const full = await invoke('task_detail', { id });
      expanded.add(id);
      host.hidden = false;
      host.textContent = '';
      host.append(el('div', {
        class: 'muted',
        text: full.waiting_since ? t('waiting_since', { since: full.waiting_since }) : t('state', { state: full.state }),
      }));
      const p = full.pending;
      if (p) {
        host.append(el('pre', {
          class: 'args',
          text: p.kind === 'approval'
            ? `${t('tool_risk', { tool: p.tool || '?', risk: p.risk || '?' })}\n${p.summary || ''}`
            : t('task_waiting', { question: p.question || '' }),
        }));
      }
    }

    function cardFor(task) {
      const cached = cards.get(task.id);
      if (cached) return cached;
      const node = el('div', { class: 'card task' });
      const body = el('div', { class: 'body' });
      const name = el('b');
      const pill = el('span', { class: 'pill' });
      const title = el('div');
      title.append(name, document.createTextNode(' '), pill);
      const msg = el('div', { class: 'muted' });
      const code = el('div', { class: 'notice' });
      // A checkpoint that would not parse: the card must say the state is unknown rather
      // than look like a task with nothing waiting.
      const broken = el('div', { class: 'notice' });
      const pending = el('div');
      const detail = el('div', { class: 'muted' });
      detail.hidden = true;
      const actions = el('div', { class: 'actions' });
      body.append(title, msg, broken, code, pending, detail);
      node.append(body, actions);
      const card = { node, parts: { name, pill, msg, broken, code, pending, detail, actions }, pendingSig: null, actionsSig: null };
      cards.set(task.id, card);
      return card;
    }

    function patchCard(task) {
      const card = cardFor(task);
      const p = card.parts;
      p.name.textContent = task.name;
      p.pill.textContent = task.state;
      p.pill.className = 'pill' + (PILL[task.state] ? ' ' + PILL[task.state] : '');

      // 最近一条 TaskUpdated.message wins; `result` is the fallback so a task
      // created before this window opened still has something to show.
      const msg = lastMsg.get(task.id) || task.result || '';
      p.msg.textContent = msg;
      p.msg.hidden = !msg;

      p.broken.textContent = task.checkpoint_error || '';
      p.broken.hidden = !task.checkpoint_error;

      // A successful retry can retain the earlier permission error in storage.
      const code = task.state === 'completed' ? '' : task.error_code || '';
      p.code.textContent = '';
      p.code.hidden = !code;
      if (code) {
        p.code.append(el('code', { text: code }));
        const status = task.state === 'completed_unverified' ? t('task_unverified') : t('not_finished');
        p.code.append(document.createTextNode(' ' + status));
      }

      const pendingSig = task.pending ? JSON.stringify(task.pending) : '';
      if (pendingSig !== card.pendingSig) {
        card.pendingSig = pendingSig;
        p.pending.textContent = '';
        if (task.pending) p.pending.append(pendingBlock(task));
      }

      const actionsSig = LIVE.includes(task.state) ? 'live' : '';
      if (actionsSig !== card.actionsSig) {
        card.actionsSig = actionsSig;
        p.actions.textContent = '';
        if (actionsSig) {
          p.actions.append(act(t('details'), () => loadDetail(task.id, p.detail)));
          p.actions.append(act(t('cancel'), () => invoke('cancel_task', { id: task.id })));
        }
      }
      p.detail.hidden = !expanded.has(task.id);
      return card;
    }

    function renderTasks(tasks) {
      const host = $('tasks');
      const alive = new Set();
      const order = tasks.map((task) => { alive.add(task.id); return patchCard(task).node; });
      for (const [id, card] of cards) {
        if (alive.has(id)) continue;
        card.node.remove();
        cards.delete(id);
        expanded.delete(id);
        lastMsg.delete(id);
      }
      // Reorder only the nodes that are actually out of place, so untouched
      // cards keep their scroll anchor.
      let cursor = host.firstElementChild;
      for (const node of order) {
        if (node === cursor) { cursor = cursor.nextElementSibling; continue; }
        host.insertBefore(node, cursor);
      }
      $('tasksEmpty').hidden = tasks.length > 0;
      pruneApprovals(tasks);
    }

    // ── 批准卡：急事先亮出来 ────────────────────────────────────────
    // ApprovalRequest is pushed the moment a tool asks for a human, which can
    // land before the task poll sees `pending`. The card is built from the
    // event alone and back-filled with the task's 来历 (name + arguments).
    async function approvalCard(d) {
      const id = String((d && d.id) || '');
      if (!id) return;
      const host = $('approvals');
      if ($('approval-' + id)) return;
      const card = el('div', { class: 'card', attrs: { id: 'approval-' + id } });
      card.dataset.born = String(Date.now());
      const head = el('div');
      head.append(el('span', { class: 'pill warn', text: t('needs_you') }));
      head.append(document.createTextNode(' '));
      head.append(el('b', { text: t('tool_risk', { tool: (d && d.tool) || '?', risk: (d && d.risk) || '?' }) }));
      card.append(head);
      card.append(el('div', { text: t('needs_you') }));
      const from = el('div', { class: 'muted', text: t('origin_loading') });
      card.append(from);
      const row = el('div', { class: 'row' });
      row.append(act(t('approve'), () => invoke('approve_task', { id })));
      row.append(act(t('deny'), () => invoke('deny_task', { id })));
      card.append(row);
      host.prepend(card);
      try {
        const full = await invoke('task_detail', { id });
        const bits = [full.name || id.slice(0, 8), t('state', { state: full.state })];
        if (full.pending && full.pending.summary) bits.push(full.pending.summary);
        from.textContent = t('origin', { origin: '' }) + bits.join(' · ');
        lastMsg.set(id, lastMsg.get(id) || full.name || '');
      } catch (e) {
        from.textContent = t('origin_task', { id: id.slice(0, 8), why: String(e) });
      }
    }

    function pruneApprovals(tasks) {
      const pending = new Set(tasks.filter((t) => t.pending && t.pending.kind === 'approval').map((t) => t.id));
      for (const card of [...$('approvals').children]) {
        const id = card.id.replace('approval-', '');
        if (pending.has(id)) continue;
        // Young cards are kept: the event may beat the next poll to the row.
        if (Date.now() - Number(card.dataset.born || 0) < 3000) continue;
        card.remove();
      }
    }

    // ── 标注：overlay 画画，这里只给一张能读的清单 ──────────────────
    function renderAnnotations(plan) {
      const items = (plan && Array.isArray(plan.items)) ? plan.items : [];
      const host = $('planItems');
      host.textContent = '';
      for (const item of items) {
        const row = el('div');
        const title = item.label || item.text || t('screen', { screen: item.screen });
        row.append(el('b', { text: title }));
        if (item.target) {
          row.append(document.createTextNode(` · (${Math.round(item.target.x)}, ${Math.round(item.target.y)})`));
        }
        if (item.text && item.text !== title) row.append(el('div', { class: 'muted', text: item.text }));
        if (item.strokes && item.strokes.length) {
          row.append(el('div', { class: 'muted', text: t('strokes', { n: item.strokes.length }) }));
        }
        host.append(row);
      }
      $('annotations').hidden = items.length === 0;
    }

    // The card above is the only place a provider can be configured, and it used
    // to disappear the moment the app was ready. That left the address with no
    // way in at all after the first run (#143).
    // The initial config may arrive after the user opens settings manually.
    $('openSettings').disabled = true;
    let settingsOpen = false;
    let providerDirty = false;
    let modelRequest = 0;
    let providerKind, defaultAddress;

    function showTarget() {
      const base = $('baseUrl').value.trim() || defaultAddress;
      $('targetNow').textContent = t('request_to', { kind: providerKind, base });
    }

    function invalidateModels() {
      ++modelRequest;
      $('models').textContent = '';
      $('models').disabled = $('save').disabled = true;
      $('fetchMsg').textContent = '';
      $('keyOffer').textContent = '';
    }

    $('baseUrl').oninput = $('key').oninput = () => {
      providerDirty = true;
      invalidateModels();
      showTarget();
    };

    async function refresh() {
      try {
        const s = await invoke('app_state');
        setState(s.state);
        $('meta').textContent = `${s.model || t('no_model')} · ${s.data_dir}`;
        $('configPath').textContent = s.config_path;
        // Moving focus to the model picker does not end a settings edit.
        if (!providerDirty) {
          providerKind = s.kind;
          defaultAddress = s.default_base_url;
          if ($('baseUrl').value !== s.base_url) $('baseUrl').value = s.base_url;
          showTarget();
          $('openSettings').disabled = false;
        }
        renderIssues(s.issues);
        // Accessibility is the one problem the app cannot fix by reading a file:
        // the switch lives in System Settings, and asking to type without it is
        // what raises a dialog with no Allow button (#144).
        $('fixPerm').hidden = !(s.issues || []).some((i) => i.includes(t('accessibility')));
        $('onboard').hidden = !settingsOpen && !!s.ready && !hasMissingPerms;
        $('chat').style.opacity = s.ready ? '1' : '.5';

        const u = await invoke('usage');
        // The token count is only shown once a provider has reported one: an empty
        // "0 in, 0 out" reads as a free day rather than a silent provider.
        // The token count is only shown once a provider has reported one: an empty
        // "0 in, 0 out" reads as a free day rather than a silent provider.
        const tokens = (u.input_tokens || u.output_tokens)
          ? t('today_tokens', { input: u.input_tokens, output: u.output_tokens })
          : '';
        $('usage').textContent =
          t('today_usage', { used: u.daily_used.toFixed(1), limit: u.daily_limit, percent: u.percent.toFixed(0) }) +
          tokens + t('about_questions', { n: u.about_questions }) + (u.blocked ? ' ' + t('blocked') : '');

        renderTasks(await invoke('tasks'));
        refreshChips();
    refreshRoutines();
      } catch (e) { showError(e); }
    }

    let hasMissingPerms = true;

    // Rebuilding these rows on a timer replaces the buttons under the user's
    // pointer, which loses the click and the focus. Redraw only when the state
    // the panel shows actually changed.
    let lastPermissionKey = null;
    let permissionProbeInFlight = false;

    function permissionKey(p) {
      return [p.screen_recording, p.accessibility, p.microphone, (p.guidance || []).join('|')]
        .join('/');
    }

    async function refreshPermissions() {
      if (permissionProbeInFlight) return null;
      permissionProbeInFlight = true;
      let p;
      try {
        p = await invoke('permissions');
      } finally {
        permissionProbeInFlight = false;
      }
      const items = [
        ['screen_recording', t('screen_recording')],
        ['accessibility', t('accessibility')],
        ['microphone', t('microphone')],
      ];
      // The microphone is not a boolean any more: "granted" is the only value
      // that means present, and "not_determined" needs a prompt, not settings.
      const present = (k, v) => (k === 'microphone' ? v === 'granted' : !!v);
      const missing = items.filter(([k]) => !present(k, p[k]));
      hasMissingPerms = missing.length > 0;
      $('permStep').hidden = missing.length === 0;

      const key = permissionKey(p);
      if (key === lastPermissionKey) return p;
      lastPermissionKey = key;

      const host = $('perms');
      host.textContent = '';
      for (const [k, label] of missing) {
        const row = el('div', { class: 'row' });
        row.append(el('span', { class: 'pill rec', text: t('missing_permission', { name: label }) }));
        const askNow = k === 'microphone' && p[k] === 'not_determined';
        row.append(permissionButton(askNow ? t('ask_mic') : t('open_settings'), k));
        host.append(row);
      }
      const guide = $('permGuide');
      guide.textContent = '';
      for (const g of p.guidance || []) guide.append(el('div', { text: g }));
      return p;
    }

    $('recheckPerm').onclick = async () => {
      try { await refreshPermissions(); await refresh(); } catch (e) { showError(e); }
    };

    function renderMemory(view) {
      const parts = [];
      if (view.preferences) parts.push(view.preferences);
      if (view.projects) parts.push(view.projects);
      $('memoryLines').textContent = parts.join('\n');
      if (view.over_budget) $('memoryLines').textContent += '\n' + t('memory_over_budget');
    }

    async function refreshMemory() {
      try { renderMemory(await invoke('memory_report')); } catch (e) { showError(e); }
    }
    refreshMemory();

    $('remember').onclick = async () => {
      const text = $('rememberText').value;
      if (!text.trim()) return;
      try {
        renderMemory(await invoke('remember', { text }));
        $('rememberText').value = '';
      } catch (e) { showError(e); }
    };

    $('forget').onclick = async () => {
      const needle = $('forgetText').value;
      if (!needle.trim()) return;
      try {
        renderMemory(await invoke('forget', { needle }));
        $('forgetText').value = '';
      } catch (e) { showError(e); }
    };

    // A chip is one earlier request, put back in the box. Clicking fills the goal
    // input rather than starting the task: the person may want to change a word.
    // The transcript lands in the goal box: the person is looking at this window, and
    // the CLI's `dictate` types into whatever has focus instead.
    $('dictate').onclick = async () => {
      const button = $('dictate');
      button.disabled = true;
      try {
        const out = await invoke('dictate', { seconds: 5 });
        const goal = $('goal');
        if (goal) goal.value = out.text;
      } catch (e) {
        showError(e);
      } finally {
        button.disabled = false;
      }
    };

    // The poll runs every two seconds, so an unconditional rebuild eats clicks that
    // land mid-rebuild and can paint an old answer over a newer one. Redraw only when
    // the list actually changed, the way the issues banner already does.
    let lastRoutinesKey = null;
    function renderRoutines(rows) {
      const key = JSON.stringify(rows);
      if (key === lastRoutinesKey) return;
      lastRoutinesKey = key;
      const host = $('routineList');
      host.textContent = '';
      for (const r of rows) {
        const line = el('div', { class: 'row' });
        const label = el('span', {
          class: 'muted',
          text: `${r.name} · ${r.schedule} · ${r.next_run}`,
        });
        const toggle = el('button', { text: r.enabled ? t('routine_off') : t('routine_on') });
        toggle.onclick = async () => {
          try { renderRoutines(await invoke('set_routine_enabled', { id: r.id, enabled: !r.enabled })); }
          catch (e) { showError(e); }
        };
        const remove = el('button', { text: t('routine_delete') });
        remove.onclick = async () => {
          try { renderRoutines(await invoke('delete_routine', { id: r.id })); }
          catch (e) { showError(e); }
        };
        line.append(label, toggle, remove);
        if (r.paused) line.append(el('span', { class: 'pill', text: t('routine_paused') }));
        host.append(line);
      }
    }

    async function refreshRoutines() {
      try { renderRoutines(await invoke('routines')); } catch (e) { showError(e); }
    }

    $('routineAdd').onclick = async () => {
      const spec = $('routineSpec').value.trim();
      const goal = $('routineGoal').value.trim();
      if (!spec || !goal) return;
      try {
        renderRoutines(await invoke('add_routine', { spec, goal }));
        $('routineSpec').value = '';
        $('routineGoal').value = '';
      } catch (e) { showError(e); }
    };

    async function refreshChips() {
      try {
        const chips = await invoke('suggestions');
        const host = $('chips');
        host.textContent = '';
        for (const chip of chips) {
          const button = el('button', { text: chip.name, class: 'chip' });
          button.onclick = () => {
            const goal = $('goal');
            if (goal) goal.value = chip.goal;
          };
          host.append(button);
        }
        host.hidden = chips.length === 0;
      } catch (e) { /* the chips are an extra, not a feature that can fail the page */ }
    }

    $('health').onclick = async () => {
      try {
        const report = await invoke('health');
        $('healthLines').textContent = report.lines
          .map((l) => `${l.verdict === 'ok' ? 'ok  ' : l.verdict === 'not_checked' ? 'skip' : 'FAIL'} ${l.text}`)
          .join('\n');
      } catch (e) { showError(e); }
    };

    refreshChips();

    // Two clicks, two calls: the second one is the only one that carries
    // `confirmed`. A checkbox the page remembers would be one decision, and this
    // is the one action that cannot be undone.
    let wipeAsked = false;
    $('wipe').onclick = async () => {
      if (!wipeAsked) {
        wipeAsked = true;
        $('wipe').textContent = t('wipe_confirm');
        $('wipeMsg').textContent = '';
        return;
      }
      wipeAsked = false;
      $('wipe').textContent = t('wipe_data');
      try {
        const report = await invoke('wipe_all_data', { confirmed: true });
        $('wipeMsg').textContent = report.all_ok
          ? t('wipe_done')
          : report.remaining.join('\n');
        $('wipeSteps').textContent = report.steps
          .map((s) => `${s.ok ? 'ok  ' : 'FAIL'} ${s.step} ${s.detail}`.trim())
          .join('\n');
        await refresh();
        refreshChips();
      } catch (e) { showError(e); }
    };

    // act() re-enables its button as soon as the handler resolves. That is wrong
    // here, because a prompt is still on screen when the handler returns, so the
    // permission row owns its own enabled state.
    function permissionButton(label, kind) {
      const b = el('button', { text: label });
      b.onclick = () => askPermission(kind, b, label);
      return b;
    }

    // The outcome is what the request produced, not the state it produced it in.
    // A system prompt is answered later, so the button says a prompt is waiting
    // and the poll above takes over from there. Leaving it live would let a
    // second click open a second input stream before the first one returned.
    async function askPermission(kind, btn) {
      const label = btn ? btn.textContent : '';
      if (btn) {
        btn.disabled = true;
        btn.textContent = t('requested');
      }
      try {
        const r = await invoke('request_permission', { kind });
        const outcome = (r && r.outcome) || 'unknown';
        if (btn && outcome === 'prompted') {
          btn.textContent = t('requested_allow');
        } else if (btn) {
          btn.disabled = false;
          btn.textContent = label;
        }
      } catch (e) {
        showError(e);
        if (btn) {
          btn.disabled = false;
          btn.textContent = label;
        }
      }
      await pollPermissions();
      await refresh();
    }

    $('openSettings').onclick = () => {
      settingsOpen = !settingsOpen;
      $('onboard').hidden = !settingsOpen;
      $('openSettings').textContent = settingsOpen ? t('collapse') : t('settings');
    };

    $('models').onchange = () => {
      $('save').disabled = !$('models').value;
    };

    $('fetch').onclick = async () => {
      providerDirty = true;
      invalidateModels();
      const request = modelRequest;
      $('fetchMsg').textContent = t('connecting');
      try {
        const models = await invoke('list_models', {
          key: $('key').value,
          baseUrl: $('baseUrl').value,
        });
        if (request !== modelRequest) return;
        const sel = $('models');
        // The first item may be a transcription or embedding model.
        if (models.length > 1) sel.add(new Option(t('choose_model'), ''));
        for (const m of models) sel.add(new Option(m, m));
        sel.disabled = models.length === 0;
        $('save').disabled = models.length !== 1;
        $('fetchMsg').textContent = t('found_models', { n: models.length });
      } catch (e) {
        if (request === modelRequest) $('fetchMsg').textContent = String(e);
      }
    };

    async function saveProvider() {
      if ($('save').disabled) return;
      const model = $('models').value;
      const fields = ['key', 'baseUrl', 'fetch', 'models', 'save'];
      for (const id of fields) $(id).disabled = true;
      try {
        await invoke('save_provider', {
          key: $('key').value,
          model,
          baseUrl: $('baseUrl').value,
        });
      } finally {
        for (const id of fields) $(id).disabled = false;
      }
      $('key').value = '';
      providerDirty = false;
      invalidateModels();
      // The card disappearing is the only other signal, and it is easy to miss.
      $('fetchMsg').textContent = t('verified_model', { model });
      await refresh();
    }

    // A keychain that refuses the write is not a failure the user can retry.
    // The encrypted file is the only way forward. The offer has its own row
    // outside #chat on purpose: not inside a node an answer overwrites, and not
    // inside the block that dims while the app is not ready, because that is
    // exactly when it is needed.
    function offerFileStore() {
      // Its own container, not the answer <pre>: four places assign textContent
      // on that node and every assignment drops every child, so a button parked
      // there vanishes at the next answer, hotkey press, or streamed delta.
      const host = $('keyOffer');
      host.textContent = '';
      host.append(act(t('to_encrypted'), async () => {
        await invoke('allow_file_store');
        await saveProvider();
      }));
    }

    $('save').onclick = async () => {
      try {
        await saveProvider();
      } catch (e) {
        const text = String(e && e.message ? e.message : e);
        $('fetchMsg').textContent = text;
        if (text.includes('E_KEY_NOT_STORED')) offerFileStore();
      }
    };

    $('fixPerm').onclick = async () => {
      await invoke('request_permission', { kind: 'accessibility' });
    };

    $('reloadConfig').onclick = async () => {
      try { await invoke('reload_config'); } catch (e) { showError(e); return; }
      $('key').value = '';
      providerDirty = false;
      invalidateModels();
      await refresh();
    };

    $('send').onclick = async () => {
      const text = $('q').value.trim();
      if (!text) return;
      $('answer').textContent = '…';
      try { $('answer').textContent = await invoke('ask_text', { text }); }
      catch (e) { showError(e); }
      refresh();
    };
    $('q').addEventListener('keydown', (e) => { if (e.key === 'Enter') $('send').click(); });
    $('stop').onclick = async () => { try { await invoke('cancel_voice'); } catch (e) { showError(e); } };
    $('selftest').onclick = async () => {
      try { $('answer').textContent = JSON.stringify(await invoke('selftest'), null, 2); }
      catch (e) { showError(e); }
    };
    $('create').onclick = async () => {
      const goal = $('goal').value.trim();
      if (!goal) return;
      try { await invoke('create_task', { goal }); $('goal').value = ''; }
      catch (e) { showError(e); }
      refresh();
    };

    await loadStrings();

    await listen('answer', (e) => {
      $('answer').textContent = e.payload;
      $('answer').className = '';
      $('subtitle').textContent = '';
      refresh();
    });
    await listen('error', (e) => { showError(e.payload); });
    await listen('recording', (e) => {
      setState(e.payload ? 'listening' : 'idle');
      if (e.payload) $('subtitle').textContent = '';
    });
    await listen('app-event', (e) => {
      const p = e.payload || {};
      const d = p.data;
      switch (p.kind) {
        case 'State': setState(String(d)); break;
        case 'Delta': appendSubtitle(d && d.text ? d.text : ''); break;
        case 'Answer':
          if (d && typeof d.text === 'string') $('answer').textContent = d.text;
          break;
        case 'Subtitle': appendSubtitle(d && d.text ? d.text : ''); break;
        case 'Dictation':
          $('subtitle').textContent = t('dictation', { text: (d && d.text) || '' });
          break;
        case 'Transcript':
          if (d && d.text) $('subtitle').textContent = t('you_said', { text: d.text });
          break;
        case 'Notice':
          notice({ code: d && d.code, message: d && d.message });
          break;
        case 'ApprovalRequest':
          notice({
            code: 'E_APPROVAL',
            message: t('task_needs_tool', { id: String((d && d.id) || '').slice(0, 8), tool: (d && d.tool) || '?' }),
          });
          approvalCard(d);
          refresh();
          break;
        case 'Annotations':
          // The overlay draws the strokes from `pointer-plan`; here the main
          // window only keeps a readable list and marks the answer.
          $('answer').className = 'planned';
          notice({ code: 'plan', message: t('plan_created', { plan: (d && d.plan_id) || '' }) });
          break;
        case 'TaskUpdated':
          if (d && d.id) {
            if (d.message) lastMsg.set(String(d.id), String(d.message));
          }
          refresh();
          break;
        case 'Usage':
          refresh();
          break;
        default:
          break;
      }
    });

    // `pointer-plan` / `pointer-clear` are broadcast to every window (the
    // overlay draws them), so the main window gets the same payload for free.
    await listen('pointer-plan', (e) => { renderAnnotations(e.payload); });
    await listen('pointer-clear', () => {
      renderAnnotations(null);
      $('answer').className = '';
    });

    // The permission rows only settle when the user answers a system prompt, so
    // one probe at start-up cannot see the answer. Poll while something is
    // missing and stop as soon as nothing is, because the promise on screen is
    // "come back here and it will have refreshed".
    async function pollPermissions() {
      if (hasMissingPerms) {
        try { await refreshPermissions(); } catch (e) {
          notice({ code: 'E_PERMISSIONS', message: String(e) });
        }
      }
    }

    refreshPermissions()
      .catch((e) => notice({ code: 'E_PERMISSIONS', message: String(e) }))
      .finally(() => refresh());
    setInterval(() => { pollPermissions().finally(refresh); }, 2000);
