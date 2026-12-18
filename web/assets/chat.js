/* EMA chat view: conversation stream, approvals, composer, inspector, files */
(function () {
  const E = window.EMA;
  const { $, $$, esc, uid, debounce, icon, api, ws, toast, openModal, closeTopModal, confirmDialog, promptDialog, copyText, openMenu, fmtTokens, fmtNum, fmtDuration, fmtClock, parseTime, fmtRelative, fmtDate, fmtTimeShort, basename, dirname, shortenPath, fmtArgsSummary, toolLabel, renderMarkdown, highlightToHtml } = E;

  const EFFORTS = [
    { value: 'low', label: '低' },
    { value: 'medium', label: '中' },
    { value: 'high', label: '高' },
  ];
  function effortLabel(v) {
    const f = EFFORTS.find((e) => e.value === v);
    return f ? f.label : (v || '默认');
  }

  const SUGGESTIONS = [
    { icon: 'search', title: '梳理这个项目的结构', desc: '读一遍入口和目录，讲清楚各部分如何协作', prompt: '请梳理当前项目的目录结构和主要模块，说明关键入口、数据流以及各部分如何协作。' },
    { icon: 'bug', title: '定位并修复失败的测试', desc: '先运行测试复现问题，再找到根因并改好', prompt: '请先运行测试，定位当前失败的测试，找到根因后修复，并重新运行测试确认。' },
    { icon: 'diff', title: '审查工作区里未提交的改动', desc: '检查 git diff，指出可能的 bug 和遗漏', prompt: '请审查工作区中未提交的改动（git diff），重点检查可能的 bug、边界情况和遗漏的测试。' },
  ];

  function emptyStream() {
    return { items: [], startedAt: 0, turn: 0 };
  }

  function createState(sid) {
    return {
      sid,
      ready: false,
      session: null,
      messages: [],
      hasMore: false,
      loadingOlder: false,
      running: false,
      waitingApproval: false,
      loop: null,
      status: null,
      draft: '',
      draftDirty: false,
      lastSavedDraft: '',
      images: [],
      model: { provider: '', model: '' },
      effort: null,
      effortDirty: false,
      config: null,
      stats: null,
      provenance: {},
      stream: emptyStream(),
      streamRendered: 0,
      pendingApproval: null,
      approvalSending: false,
      pendingSteers: [],
      aborting: false,
      sending: false,
      follow: true,
      lastSeq: 0,
      snapshotRunning: false,
      runGen: 0,
      expandedTools: new Set(),
      editingMsgId: null,
      error: null,
      inspectorOpen: false,
      filesOpen: false,
      teardown: [],
    };
  }

  let active = null;

  // ---------- mounting ----------
  function mount(container, topbar, sid) {
    unmount();
    const state = createState(sid);
    state.inspectorOpen = !!(window.matchMedia && window.matchMedia('(min-width: 1081px)').matches);
    active = state;

    container.innerHTML = `
      <div class="chat-view">
        <section class="chat-col">
          <div class="conv-scroll" id="conv-scroll" tabindex="-1">
            <div class="conv-inner" id="conv-inner">
              <div class="loading-block"><span class="spinner"></span>正在打开会话…</div>
            </div>
          </div>
          <div class="composer-wrap"><div class="composer-inner" id="composer-inner"></div></div>
        </section>
        <aside class="inspector" id="inspector" aria-label="会话概览"></aside>
      </div>`;
    state.topbar = topbar;
    state.scroll = $('#conv-scroll', container);
    state.conv = $('#conv-inner', container);
    state.composerEl = $('#composer-inner', container);
    state.inspector = $('#inspector', container);

    // Keep the inspector toggle meaningful on desktop too: it starts open
    // there and the button collapses / reopens the side panel. Below 1081px
    // it remains a closed overlay until the button is pressed.
    E.app && E.app.setInspectorOpen && E.app.setInspectorOpen(state.inspectorOpen);
    state.mq = window.matchMedia ? window.matchMedia('(min-width: 1081px)') : null;
    state.onMq = (ev) => {
      if (active !== state) return;
      state.inspectorOpen = !!ev.matches;
      E.app && E.app.setInspectorOpen && E.app.setInspectorOpen(state.inspectorOpen);
      renderTopbar();
    };
    if (state.mq && state.mq.addEventListener) state.mq.addEventListener('change', state.onMq);
    state.teardown.push(() => {
      if (state.mq && state.mq.removeEventListener) state.mq.removeEventListener('change', state.onMq);
    });

    // auto-follow tracking
    state.onScroll = () => {
      const el = state.scroll;
      if (!el) return;
      const near = el.scrollHeight - el.scrollTop - el.clientHeight < 90;
      state.follow = near;
    };
    state.scroll.addEventListener('scroll', state.onScroll, { passive: true });
    state.teardown.push(() => state.scroll && state.scroll.removeEventListener('scroll', state.onScroll));

    state.conv.addEventListener('click', (e) => onConvClick(e));
    state.composerEl.addEventListener('click', (e) => onComposerClick(e));
    state.composerEl.addEventListener('input', (e) => onComposerInput(e));
    state.composerEl.addEventListener('keydown', (e) => onComposerKeydown(e));
    state.composerEl.addEventListener('paste', (e) => onComposerPaste(e));
    state.composerEl.addEventListener('dragover', (e) => { e.preventDefault(); const c = e.target.closest('.composer'); if (c) c.classList.add('is-dragover'); });
    state.composerEl.addEventListener('dragleave', (e) => { const c = e.target.closest('.composer'); if (c && !c.contains(e.relatedTarget)) c.classList.remove('is-dragover'); });
    state.composerEl.addEventListener('drop', (e) => { e.preventDefault(); const c = e.target.closest('.composer'); if (c) c.classList.remove('is-dragover'); handleFiles(e.dataTransfer && e.dataTransfer.files); });
    state.composerEl.addEventListener('change', (e) => {
      if (e.target && e.target.id === 'composer-file') { handleFiles(e.target.files); e.target.value = ''; }
    });

    state.draftSaver = debounce(() => saveDraftNow(), 600);
    state.saveDraftNow = saveDraftNow;
    state.renderStreamSoon = scheduleStreamRender;

    renderTopbar();
    renderComposer();
    renderInspector();

    // WS
    state.onWs = (msg) => handleWsMessage(msg);
    state.offWs = ws.onMessage(state.onWs);
    state.teardown.push(() => state.offWs && state.offWs());

    if (ws.connected) subscribe();
    loadInitial();
    renderAll();
    return unmount;
  }

  function unmount() {
    if (!active) return;
    const s = active;
    active = null;
    try {
      if (s.draftDirty && s.session) {
        api(`/sessions/${encodeURIComponent(s.sid)}/draft`, { method: 'PUT', body: { text: s.draft } }).catch(() => {});
      }
      if (ws.connected) ws.unsubscribe(s.sid);
    } catch (_) {}
    if (s.filesCleanup) s.filesCleanup();
    if (s.inspectorClose) s.inspectorClose();
    s.teardown.forEach((fn) => { try { fn(); } catch (_) {} });
    E.app && E.app.setInspectorOpen && E.app.setInspectorOpen(false);
  }

  function subscribe() {
    const s = active;
    if (!s || !ws.connected) return;
    ws.subscribe(s.sid, 0).catch((err) => {
      if (active !== s) return;
      stateError(err);
    });
  }

  function stateError(err) {
    const s = active;
    if (!s) return;
    s.error = err;
    if (s.ready) return;
    const el = s.conv;
    if (el) {
      el.classList.remove('is-empty');
      el.innerHTML = `<div class="error-block">${icon('alert', 18)}<div><div>${esc(err && err.message ? err.message : '打开会话失败')}</div><button class="btn ghost sm" data-retry>重试</button></div></div>`;
    }
  }

  async function loadInitial() {
    const s = active;
    if (!s) return;
    try {
      const [detail, stats, msgs] = await Promise.all([
        api(`/sessions/${encodeURIComponent(s.sid)}`),
        api(`/sessions/${encodeURIComponent(s.sid)}/stats`).catch(() => null),
        api(`/sessions/${encodeURIComponent(s.sid)}/messages?limit=51`).catch(() => null),
      ]);
      if (active !== s) return;
      s.session = detail.session || detail;
      s.status = detail.status || null;
      if (!s.ready) {
        s.running = !!(detail.status && detail.status.status === 'running');
        if (detail.status && detail.status.loop_state) s.loop = detail.status.loop_state;
      }
      s.stats = stats;
      if (msgs) {
        const rows = Array.isArray(msgs) ? msgs : (msgs.messages || []);
        const more = rows.length > 50;
        if (!s.ready) s.messages = more ? rows.slice(-50) : rows;
        s.hasMore = more;
      }
      await loadConfig();
      if (active !== s) return;
      await loadAudit();
      if (active !== s) return;
      renderAll();
    } catch (err) {
      if (active !== s) return;
      if (!s.ready) stateError(err);
    }
  }

  async function loadConfig() {
    const s = active;
    if (!s || !s.session) return;
    try {
      const q = s.session.project_id ? `?project_id=${encodeURIComponent(s.session.project_id)}` : '';
      const cfg = await api(`/config${q}`);
      if (active !== s) return;
      s.config = cfg;
      if (!s.model.provider && !s.model.model) {
        s.model = { provider: cfg.config.model.provider, model: cfg.config.model.model };
      }
      if (!s.effortDirty) s.effort = cfg.config.model.reasoning_effort || null;
    } catch (_) {}
  }

  async function loadAudit() {
    const s = active;
    if (!s) return;
    try {
      const audit = await api(`/sessions/${encodeURIComponent(s.sid)}/audit`);
      if (active !== s) return;
      const map = {};
      const list = (audit && audit.provenance) || [];
      for (const p of list) {
        if (p.call_id) map[p.call_id] = p;
      }
      s.provenance = map;
    } catch (_) {}
  }

  async function reloadMessages() {
    const s = active;
    if (!s) return;
    const rows = await api(`/sessions/${encodeURIComponent(s.sid)}/messages?limit=50`);
    if (active !== s) return;
    const list = Array.isArray(rows) ? rows : (rows.messages || []);
    s.messages = list;
    s.hasMore = list.length >= 50;
    renderMessages();
  }

  function loadOlder() {
    const s = active;
    if (!s || s.loadingOlder || !s.messages.length) return;
    s.loadingOlder = true;
    renderMessages();
    const oldest = s.messages[0];
    api(`/sessions/${encodeURIComponent(s.sid)}/messages?before=${encodeURIComponent(oldest.id)}&limit=50`)
      .then((rows) => {
        if (active !== s) return;
        const list = Array.isArray(rows) ? rows : (rows.messages || []);
        const el = s.scroll;
        const prevH = el.scrollHeight;
        const prevTop = el.scrollTop;
        s.messages = list.concat(s.messages);
        s.hasMore = list.length >= 50;
        s.loadingOlder = false;
        renderMessages(true);
        el.scrollTop = prevTop + (el.scrollHeight - prevH);
      })
      .catch((err) => {
        if (active !== s) return;
        s.loadingOlder = false;
        renderMessages();
        toast(err.message || '加载更早消息失败', 'error');
      });
  }

  // ---------- websocket ----------
  function handleWsMessage(msg) {
    const s = active;
    if (!s || !msg) return;
    if (msg.type === '__connected') { subscribe(); return; }
    if (msg.type === '__disconnected') { return; }
    if (msg.type === 'snapshot' && msg.session_id === s.sid) {
      s.ready = true;
      s.error = null;
      s.session = msg.session || s.session;
      s.running = !!(msg.status && (msg.status.status === 'running' || msg.status.status === 'waiting_approval'));
      s.snapshotRunning = s.running;
      s.snapshotRunId = msg.loop && msg.loop.run_id ? msg.loop.run_id : null;
      s.snapshotRunStartSeq = msg.run_start_seq || 0;
      s.replayStarted = false;
      s.waitingApproval = !!(msg.status && msg.status.status === 'waiting_approval');
      s.loop = msg.loop || null;
      s.lastSeq = msg.last_seq || 0;
      s.stream = emptyStream();
      s.pendingApproval = null;
      s.pendingSteers = [];
      s.aborting = false;
      const tail = msg.messages_tail || [];
      s.messages = tail;
      if (msg.draft != null) {
        const ta = $('#composer-text');
        if (!ta || document.activeElement !== ta) {
          s.draft = msg.draft;
          s.lastSavedDraft = msg.draft;
          s.draftDirty = false;
          if (ta) { ta.value = msg.draft; autoGrow(ta); }
        }
      }
      renderAll();
      loadConfig().then(() => { if (active === s) { renderComposer(); renderInspector(); renderTopbar(); } });
      return;
    }
    if (msg.type === 'draft' && msg.session_id === s.sid) {
      if (msg.text == null) return;
      const ta = $('#composer-text');
      if (ta && document.activeElement === ta) return;
      s.draft = msg.text;
      s.lastSavedDraft = msg.text;
      s.draftDirty = false;
      if (ta) { ta.value = msg.text; autoGrow(ta); }
      return;
    }
    if (msg.type === 'resync' && msg.session_id === s.sid) {
      resyncSession();
      return;
    }
    if (msg.type === 'event' && msg.session_id === s.sid) {
      if (msg.seq <= s.lastSeq) {
        // Backlog frames replayed after the snapshot may include completed
        // runs. Replaying their run_end would clear the live state (and hide
        // a pending approval), so only replay the run that is still active.
        if (!s.snapshotRunning) return;
        const startSeq = s.snapshotRunStartSeq || 0;
        if (startSeq) {
          if (msg.seq < startSeq) return;
        } else if (!s.replayStarted) {
          const ev = msg.event || {};
          if (ev.type === 'run_start' && ev.run_id === s.snapshotRunId) s.replayStarted = true;
          else return;
        }
      } else {
        s.lastSeq = msg.seq;
      }
      processEvent(msg.event);
      return;
    }
    if (msg.type === 'session_status' && msg.session_id === s.sid) {
      // global status frame; keep the local run state authoritative once events arrive
      return;
    }
    if (msg.type === 'ack' && msg.req_id) {
      const pending = ws.pending && ws.pending.get(msg.req_id);
      if (pending) return; // core handles resolution
      return;
    }
  }

  async function resyncSession() {
    const s = active;
    if (!s) return;
    try {
      const [detail, stats, rows] = await Promise.all([
        api(`/sessions/${encodeURIComponent(s.sid)}`),
        api(`/sessions/${encodeURIComponent(s.sid)}/stats`).catch(() => null),
        api(`/sessions/${encodeURIComponent(s.sid)}/messages?limit=50`),
      ]);
      if (active !== s) return;
      s.session = detail.session || detail;
      s.status = detail.status || null;
      s.stats = stats;
      const list = Array.isArray(rows) ? rows : (rows.messages || []);
      s.messages = list;
      s.hasMore = list.length >= 50;
      renderAll();
    } catch (_) {}
  }

  function processEvent(ev) {
    const s = active;
    if (!s || !ev) return;
    switch (ev.type) {
      case 'run_start':
        s.runGen++;
        s.running = true;
        s.aborting = false;
        s.waitingApproval = false;
        s.pendingApproval = null;
        s.stream = emptyStream();
        s.loop = { turn: 0, max_turns: s.loop ? s.loop.max_turns : null, started_at: Date.now() };
        s.follow = true;
        renderTopbar();
        renderComposer();
        renderInspector();
        break;
      case 'turn_start':
        s.loop = Object.assign({}, s.loop || {}, { turn: ev.turn, max_turns: ev.max_turns || (s.loop && s.loop.max_turns) });
        s.stream.turn = ev.turn;
        renderTopbar();
        renderInspector();
        break;
      case 'text_delta':
        appendStream('text', ev.text || '');
        break;
      case 'thinking_delta':
        appendStream('thinking', ev.text || '');
        break;
      case 'tool_start':
        addTool({ call_id: ev.call_id, name: ev.name, input: ev.input, status: 'running', timeout_ms: ev.timeout_ms });
        break;
      case 'tool_update': {
        const t = findTool(ev.call_id);
        if (t) { t.partial = (t.partial || '') + (ev.partial || ev.chunk || ''); scheduleStreamRender(); }
        break;
      }
      case 'tool_end': {
        const t = findTool(ev.call_id);
        if (t) {
          t.status = ev.ok ? 'ok' : 'fail';
          t.output = ev.output || '';
          t.duration_ms = ev.duration_ms || 0;
          t.timeout_ms = ev.timeout_ms || t.timeout_ms;
        }
        if (s.pendingApproval && s.pendingApproval.call_id === ev.call_id) {
          s.pendingApproval = null;
          s.waitingApproval = false;
          renderComposer();
        }
        renderTopbar();
        scheduleStreamRender();
        break;
      }
      case 'policy_decision': {
        const t = findTool(ev.call_id) || addTool({ call_id: ev.call_id, name: ev.tool || ev.name || 'tool', input: ev.input, status: ev.decision === 'deny' ? 'fail' : 'running' });
        t.decision = ev.decision;
        t.rule = ev.rule;
        t.reason = ev.detail || ev.reason || '';
        if (ev.decision === 'ask') {
          s.pendingApproval = { call_id: ev.call_id, name: t.name, input: t.input, reason: t.reason, rule: t.rule, timeout_ms: ev.timeout_ms };
          s.waitingApproval = true;
          renderTopbar();
          renderComposer();
          scrollToBottom();
        } else if (ev.decision === 'deny') {
          t.status = 'fail';
          if (s.pendingApproval && s.pendingApproval.call_id === ev.call_id) {
            s.pendingApproval = null;
            s.waitingApproval = false;
            renderComposer();
            renderTopbar();
          }
        } else if (ev.decision === 'allow') {
          if (s.pendingApproval && s.pendingApproval.call_id === ev.call_id) {
            s.pendingApproval = null;
            s.waitingApproval = false;
            renderComposer();
            renderTopbar();
          }
          if (t.status === 'waiting') t.status = 'running';
        }
        scheduleStreamRender();
        break;
      }
      case 'role_start':
        s.stream.items.push({ kind: 'role', run_id: ev.run_id, role: ev.role, task: ev.task || '', status: 'running', turns: 0 });
        scheduleStreamRender();
        break;
      case 'role_update': {
        const r = s.stream.items.find((i) => i.kind === 'role' && i.run_id === ev.run_id);
        if (r) { r.status = ev.status || r.status; r.turns = ev.turns || r.turns; }
        scheduleStreamRender();
        break;
      }
      case 'role_end': {
        const r = s.stream.items.find((i) => i.kind === 'role' && i.run_id === ev.run_id);
        if (r) { r.status = ev.status || 'done'; r.report = ev.report || ''; r.turns = ev.turns || r.turns; }
        scheduleStreamRender();
        break;
      }
      case 'compaction':
        s.stream.items.push({ kind: 'trace', icon: 'layers', text: `上下文已压缩 · ${fmtTokens(ev.tokens_before || 0)} → ${fmtTokens(ev.tokens_after || 0)} tokens` });
        scheduleStreamRender();
        break;
      case 'steer_applied':
        applySteerApplied(ev);
        break;
      case 'run_end':
        handleRunEnd(ev);
        break;
      default:
        break;
    }
  }

  function appendStream(kind, text) {
    const s = active;
    if (!s) return;
    const items = s.stream.items;
    const last = items[items.length - 1];
    if (last && last.kind === kind) last.text = (last.text || '') + text;
    else items.push({ kind, text });
    scheduleStreamRender();
  }

  function addTool(t) {
    const s = active;
    if (!s) return null;
    const item = Object.assign({ kind: 'tool', status: 'running', partial: '', output: '', duration_ms: 0 }, t);
    s.stream.items.push(item);
    scheduleStreamRender();
    return item;
  }

  function findTool(callId) {
    const s = active;
    if (!s || !callId) return null;
    return s.stream.items.find((i) => i.kind === 'tool' && i.call_id === callId) || null;
  }

  function applySteerApplied(ev) {
    const s = active;
    if (!s) return;
    const text = ev.text || '';
    const idx = s.pendingSteers.findIndex((p) => p.text === text);
    if (idx >= 0) s.pendingSteers.splice(idx, 1);
    else if (s.pendingSteers.length) s.pendingSteers.shift();
    // server persists the steer as a user message; keep the live view in sync
    s.messages.push({
      id: 'steer-' + uid(),
      created_at: Date.now(),
      payload: { kind: 'message', role: 'user', content: [{ type: 'text', text }] },
      _local: true,
    });
    renderMessages();
    renderComposer();
  }

  async function handleRunEnd(ev) {
    const s = active;
    if (!s) return;
    const gen = s.runGen;
    s.running = false;
    s.aborting = false;
    s.waitingApproval = false;
    s.pendingApproval = null;
    s.pendingSteers = [];
    renderTopbar();
    renderComposer();
    const reason = ev && ev.reason;
    if (reason && reason !== 'done' && reason !== 'canceled') {
      const reasonText = {
        error: '运行出错', overflow: '上下文溢出', turn_limit: '达到轮次上限', stalled: '运行停滞',
        time_limit: '达到时间上限', budget_exceeded: '超出预算上限',
      }[reason] || '运行未正常结束';
      toast(ev.error || reasonText, 'error');
    } else if (reason === 'canceled') {
      toast('已停止生成', 'info');
    }
    s.snapshotRunning = false;
    if (document.hidden) document.title = '● 已完成 · EMA';
    try {
      const [detail, stats, rows] = await Promise.all([
        api(`/sessions/${encodeURIComponent(s.sid)}`),
        api(`/sessions/${encodeURIComponent(s.sid)}/stats`).catch(() => null),
        api(`/sessions/${encodeURIComponent(s.sid)}/messages?limit=51`),
      ]);
      if (active !== s || s.runGen !== gen) return;
      s.session = detail.session || s.session;
      s.status = detail.status || null;
      s.stats = stats;
      const all = Array.isArray(rows) ? rows : (rows.messages || []);
      s.hasMore = all.length > 50;
      s.messages = s.hasMore ? all.slice(-50) : all;
      s.stream = emptyStream();
      await loadAudit();
      if (active !== s || s.runGen !== gen) return;
      renderAll();
      E.app && E.app.refreshSessions && E.app.refreshSessions();
    } catch (err) {
      if (active !== s) return;
      s.stream.items.push({ kind: 'trace', icon: 'alert', text: '刷新消息失败：' + (err.message || '未知错误') });
      scheduleStreamRender();
    }
  }

  function scrollToBottom(force) {
    const s = active;
    if (!s || !s.scroll) return;
    if (!force && !s.follow) return;
    s.scroll.scrollTop = s.scroll.scrollHeight;
  }

  // ---------- rendering ----------
  function renderAll() {
    const s = active;
    if (!s) return;
    renderTopbar();
    renderMessages();
    renderComposer();
    renderInspector();
  }

  function renderTopbar() {
    const s = active;
    if (!s || !s.topbar) return;
    const session = s.session;
    const title = session ? session.title : '加载中…';
    const status = statusInfo(s);
    const modelText = s.model.model || (s.config && s.config.config.model.model) || '未选择模型';
    s.topbar.innerHTML = `
      <button class="topbar-menu" data-tb="menu" aria-label="打开导航">${icon('menu', 20)}</button>
      <button class="icon-btn topbar-back" data-tb="workspace" title="返回工作区" aria-label="返回工作区">${icon('arrowLeft', 18)}</button>
      <div class="topbar-title-wrap">
        <button class="topbar-title" data-tb="rename" title="重命名会话">
          <span>${esc(title)}</span>${icon('edit', 13)}
        </button>
        <div class="topbar-sub" title="${session ? esc(session.cwd) : ''}">${session ? esc(shortenPath(session.cwd, 64)) : ''}</div>
      </div>
      <div class="topbar-actions">
        <span class="status-pill ${status.cls}">${status.spinner ? '<span class="spinner" style="width:11px;height:11px;border-width:1.6px"></span>' : '<span class="session-dot"></span>'}<span class="status-text">${esc(status.text)}</span></span>
        <button class="model-chip-btn hide-xs" data-tb="model" title="切换模型">${icon('model', 15)}<span class="model-name">${esc(modelText)}</span>${icon('chevronDown', 13)}</button>
        <button class="icon-btn" data-tb="files" title="浏览工作区文件" aria-label="浏览工作区文件">${icon('folder', 18)}</button>
        <button class="icon-btn ${s.inspectorOpen ? 'is-active' : ''}" data-tb="inspector" title="${s.inspectorOpen ? '收起会话概览' : '展开会话概览'}" aria-label="${s.inspectorOpen ? '收起会话概览' : '展开会话概览'}" aria-pressed="${s.inspectorOpen ? 'true' : 'false'}">${icon('panel', 18)}</button>
        <button class="icon-btn" data-tb="more" title="更多操作" aria-label="更多操作">${icon('more', 18)}</button>
      </div>`;

    const bind = (name, fn) => {
      const el = s.topbar.querySelector(`[data-tb="${name}"]`);
      if (el) el.addEventListener('click', fn);
    };
    bind('menu', () => E.app && E.app.setSidebarOpen && E.app.setSidebarOpen(true));
    bind('workspace', goToWorkspace);
    bind('rename', renameSession);
    bind('model', (e) => openModelMenu(e.currentTarget));
    bind('files', openFilesDrawer);
    bind('inspector', toggleInspector);
    bind('more', (e) => openSessionMenu(e.currentTarget));
  }

  function goToWorkspace() {
    const s = active;
    if (!s) return;
    const pid = s.session && s.session.project_id;
    E.app && E.app.navigate && E.app.navigate(pid ? '#/workspace/' + encodeURIComponent(pid) : '#/');
  }

  function statusInfo(s) {
    if (s.waitingApproval) return { cls: 'is-waiting', text: '等待批准', spinner: false };
    if (s.running) {
      const turn = s.loop && s.loop.turn ? s.loop.turn : (s.stream.turn || 0);
      return { cls: 'is-running', text: turn ? `运行中 · 第 ${turn} 轮` : '运行中', spinner: true };
    }
    return { cls: 'is-idle', text: '空闲', spinner: false };
  }

  function renderMessages(preserveScroll) {
    const s = active;
    if (!s || !s.conv) return;
    if (!s.ready && !s.messages.length) return;
    const el = s.conv;
    const empty = !s.messages.length && !s.running && s.ready;
    el.classList.toggle('is-empty', empty);
    if (empty) {
      const project = s.session && s.session.project_id;
      el.innerHTML = `
        <div class="chat-empty">
          <div class="chat-empty-kicker">${icon('spark', 16)} EMA 编码代理</div>
          <h1>把任务交给 EMA，它会读代码、改文件、跑命令。</h1>
          <p class="chat-empty-lede">描述你想完成的事，或者从下面挑一个开始。每一步工具调用都会展示出来，需要你确认的操作会先停下来询问。</p>
          <div class="chat-empty-meta">
            <span>工作区</span>
            <span class="meta-path" title="${esc(s.session ? s.session.cwd : '')}">${esc(s.session ? shortenPath(s.session.cwd, 56) : '')}</span>
            ${project ? `<span class="badge pine">${icon('folder', 12)} 项目</span>` : ''}
            <button class="btn subtle sm" data-open-files>${icon('folder', 14)} 浏览文件</button>
          </div>
          <div class="suggestions">
            ${SUGGESTIONS.map((sg, i) => `
              <button class="suggestion" data-suggest="${i}">
                <span class="suggestion-ico">${icon(sg.icon, 15)}</span>
                <span><span class="suggestion-title">${esc(sg.title)}</span><span class="suggestion-desc" style="display:block">${esc(sg.desc)}</span></span>
              </button>`).join('')}
          </div>
        </div>`;
      return;
    }

    const resultMap = {};
    const prov = s.provenance || {};
    for (const m of s.messages) {
      const p = m.payload || {};
      if (p.kind === 'tool_result' && p.call_id) resultMap[p.call_id] = p;
    }

    let html = '';
    if (s.hasMore) {
      html += `<div class="load-more-wrap"><button class="btn ghost sm" data-load-older ${s.loadingOlder ? 'disabled' : ''}>${s.loadingOlder ? '<span class="spinner" style="width:12px;height:12px"></span>' : icon('chevronUp', 14)} ${s.loadingOlder ? '正在加载' : '加载更早消息'}</button></div>`;
    }

    let lastUserIdx = -1;
    for (let i = s.messages.length - 1; i >= 0; i--) {
      const p = s.messages[i].payload || {};
      if (p.kind === 'message' && p.role === 'user') { lastUserIdx = i; break; }
    }

    s.messages.forEach((m, idx) => {
      html += messageHtml(m, idx, { resultMap, prov, lastUserIdx, running: s.running });
    });

    html += `<div id="stream-slot"></div>`;
    el.innerHTML = html;
    const slot = $('#stream-slot', el);
    if (slot) slot.innerHTML = streamHtml();
    if (preserveScroll) return;
    if (s.follow) scrollToBottom(true);
    else requestAnimationFrame(() => { if (active === s && s.scroll) s.scroll.scrollTop = s.scroll.scrollTop; });
  }

  function messageHtml(m, idx, ctx) {
    const p = m.payload || {};
    const time = m.created_at ? `<span title="${esc(fmtDate(m.created_at))}">${esc(fmtTimeShort(m.created_at))}</span>` : '';
    if (p.kind === 'message') {
      if (p.role === 'user') {
        const images = [];
        let text = '';
        for (const b of p.content || []) {
          if (b.type === 'text') text += (text ? '\n' : '') + (b.text || '');
          else if (b.type === 'image') images.push(b);
        }
        const isLast = idx === ctx.lastUserIdx;
        return `<div class="msg msg-user" data-msg="${esc(m.id || '')}">
          <div class="msg-user-bubble">${esc(text)}${images.map((im) => `<img class="msg-image" src="data:${esc(im.mime || 'image/png')};base64,${esc(im.data || '')}" alt="用户上传的图片">`).join('')}</div>
          <div class="msg-user-meta">${time}${isLast && !ctx.running ? `<button data-edit-msg="${esc(m.id || '')}" title="编辑并重新发送这条消息">${icon('edit', 12)} 编辑重试</button>` : ''}</div>
        </div>`;
      }
      if (p.role === 'assistant') {
        const body = assistantBodyHtml(p, ctx);
        const usage = p.usage ? `<span class="msg-model">${fmtTokens((p.usage.prompt_tokens || 0) + (p.usage.completion_tokens || 0))} tok</span>` : '';
        return `<div class="msg msg-assistant">
          <div class="msg-avatar">${brandMark()}</div>
          <div class="msg-assistant-body">
            <div class="msg-meta">${time}${usage}</div>
            ${body || '<div class="md"><p style="color:var(--ink-3)">（无文本内容）</p></div>'}
          </div>
        </div>`;
      }
      if (p.role === 'system') {
        const text = (p.content || []).filter((b) => b.type === 'text').map((b) => b.text).join('\n');
        return `<div class="trace-note"><span>${icon('info', 13)} <strong>系统</strong> ${esc(shortenText(text, 140))}</span></div>`;
      }
      return '';
    }
    if (p.kind === 'tool_result') return '';
    if (p.kind === 'model_change') {
      return `<div class="trace-note"><span>${icon('model', 13)} 模型切换为 <strong>${esc(p.provider)} / ${esc(p.id)}</strong></span></div>`;
    }
    if (p.kind === 'reasoning_effort_change') {
      return `<div class="trace-note"><span>${icon('spark', 13)} 推理强度设为 <strong>${esc(effortLabel(p.effort))}</strong></span></div>`;
    }
    if (p.kind === 'compaction') {
      return `<div class="trace-note"><span>${icon('layers', 13)} 上下文已压缩 · <strong>${fmtTokens(p.tokens_before || 0)} → ${fmtTokens(p.tokens_after || 0)} tokens</strong></span></div>`;
    }
    if (p.kind === 'context_edit') {
      return `<div class="trace-note"><span>${icon('scissors', 13)} 已清理上下文 · 移除 ${(p.removed_message_ids || []).length} 条消息</span></div>`;
    }
    if (p.kind === 'provenance') {
      return `<div class="trace-note"><span>${icon('shield', 13)} ${esc(p.rule || '策略')} · ${esc(p.decision || '')}</span></div>`;
    }
    return '';
  }

  function assistantBodyHtml(p, ctx) {
    let html = '';
    for (const b of p.content || []) {
      if (b.type === 'thinking') {
        const text = b.thinking || b.text || '';
        if (!text.trim()) continue;
        html += `<details class="thinking"><summary>${icon('chevronRight', 13)} 思考过程<span class="think-note">${text.length} 字</span></summary><div class="thinking-body">${esc(text)}</div></details>`;
      } else if (b.type === 'text') {
        if ((b.text || '').trim()) html += `<div class="md">${renderMarkdown(b.text)}</div>`;
      } else if (b.type === 'tool_call') {
        const res = ctx.resultMap[b.id];
        const pv = ctx.prov[b.id];
        const tool = {
          kind: 'tool',
          call_id: b.id,
          name: b.name,
          input: b.arguments,
          status: res ? (res.ok ? 'ok' : 'fail') : (ctx.running ? 'running' : 'fail'),
          output: res ? res.output : '',
          duration_ms: res ? res.duration_ms : 0,
          decision: pv ? pv.decision : null,
          rule: pv ? pv.rule : null,
          reason: pv ? pv.detail : null,
        };
        html += toolCardHtml(tool, false);
      }
    }
    return html;
  }

  function shortenText(text, max) {
    const t = (text || '').replace(/\s+/g, ' ').trim();
    return t.length > max ? t.slice(0, max - 1) + '…' : t;
  }

  function brandMark() {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M5 7h14M5 12h9M5 17h11" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"/><circle cx="18.5" cy="16.5" r="2" fill="#d9962b"/></svg>`;
  }

  function streamHtml() {
    const s = active;
    if (!s) return '';
    const items = s.stream.items;
    let html = '';
    for (const it of items) {
      if (it.kind === 'text') {
        if (!(it.text || '').trim()) continue;
        html += `<div class="msg msg-assistant"><div class="msg-avatar">${brandMark()}</div><div class="msg-assistant-body"><div class="md">${renderMarkdown(it.text)}</div></div></div>`;
      } else if (it.kind === 'thinking') {
        if (!(it.text || '').trim()) continue;
        html += `<div class="msg msg-assistant"><div class="msg-avatar" style="visibility:hidden">${brandMark()}</div><div class="msg-assistant-body"><details class="thinking"><summary>${icon('chevronRight', 13)} ${s.running ? '正在思考' : '思考过程'}<span class="think-note">${it.text.length} 字</span></summary><div class="thinking-body">${esc(it.text)}</div></details></div></div>`;
      } else if (it.kind === 'tool') {
        html += `<div class="msg msg-assistant"><div class="msg-avatar" style="visibility:hidden">${brandMark()}</div><div class="msg-assistant-body">${toolCardHtml(it, true)}</div></div>`;
      } else if (it.kind === 'role') {
        html += `<div class="msg msg-assistant"><div class="msg-avatar" style="visibility:hidden">${brandMark()}</div><div class="msg-assistant-body">${roleCardHtml(it)}</div></div>`;
      } else if (it.kind === 'trace') {
        html += `<div class="trace-note"><span>${icon(it.icon || 'info', 13)} ${esc(it.text)}</span></div>`;
      }
    }
    if (s.running) {
      if (!items.length) {
        html += `<div class="streaming-indicator"><span class="spinner" style="width:13px;height:13px"></span> EMA 正在准备…</div>`;
      } else {
        const last = items[items.length - 1];
        if (last.kind === 'text') html += `<div class="msg msg-assistant"><div class="msg-avatar" style="visibility:hidden">${brandMark()}</div><div class="msg-assistant-body"><span class="streaming-cursor"></span></div></div>`;
        else if (last.kind === 'thinking') html += `<div class="streaming-indicator" style="padding-left:38px"><span class="spinner" style="width:12px;height:12px"></span> 正在思考…</div>`;
        else if (last.kind === 'tool' && last.status === 'running') html += `<div class="streaming-indicator" style="padding-left:38px"><span class="spinner" style="width:12px;height:12px"></span> 正在执行 ${esc(toolLabel(last.name))}…</div>`;
      }
    }
    return html;
  }

  function toolCardHtml(t, live) {
    const s = active;
    const open = s && s.expandedTools.has(t.call_id);
    const status = t.status || 'running';
    const statusIco = status === 'ok' ? icon('check', 12) : status === 'fail' ? icon('x', 12) : status === 'waiting' ? icon('clock', 12) : '<span class="spinner"></span>';
    const summary = fmtArgsSummary(t.name, t.input);
    const policy = policyText(t);
    const input = t.input;
    let body = '';
    if (policy) body += `<div class="tool-policy">${icon('shield', 14)}<div>${policy}</div></div>`;
    if (input != null && !(typeof input === 'object' && Object.keys(input).length === 0)) {
      const cmd = input && typeof input === 'object' && typeof input.command === 'string' ? input.command : null;
      if (cmd != null) {
        body += `<div class="tool-section"><div class="tool-section-label">命令</div><pre class="tool-pre is-wrap">${esc(cmd)}</pre></div>`;
      } else {
        body += `<div class="tool-section"><div class="tool-section-label">参数</div><pre class="tool-args">${esc(JSON.stringify(input, null, 2))}</pre></div>`;
      }
    }
    const out = t.output || t.partial || '';
    if (out) {
      const clipped = out.length > 24000 ? out.slice(0, 24000) + '\n…（输出较长，已截断显示）' : out;
      body += `<div class="tool-section"><div class="tool-section-label">${t.partial && !t.output ? '实时输出' : '输出'}</div><pre class="tool-pre is-output">${esc(clipped)}</pre></div>`;
    } else if (status === 'running' && !t.partial) {
      body += `<div class="tool-section"><div class="tool-section-label">输出</div><pre class="tool-args" style="color:var(--ink-3)">等待输出…</pre></div>`;
    }
    const cls = 'tool-card' + (open ? ' is-open' : '') + (status === 'fail' ? ' is-fail' : '') + (status === 'waiting' ? ' is-waiting' : '');
    return `<div class="${cls}" data-tool="${esc(t.call_id || '')}">
      <button class="tool-head" data-tool-toggle="${esc(t.call_id || '')}" aria-expanded="${open ? 'true' : 'false'}">
        <span class="tool-status ${status === 'ok' ? 'ok' : status === 'fail' ? 'fail' : 'running'}">${statusIco}</span>
        <span class="tool-name">${esc(toolLabel(t.name))}</span>
        <span class="tool-summary">${esc(summary || t.name || '')}</span>
        ${t.duration_ms ? `<span class="tool-dur">${esc(fmtDuration(t.duration_ms))}</span>` : ''}
        <span class="tool-chev">${icon('chevronDown', 14)}</span>
      </button>
      <div class="tool-body">${body}</div>
    </div>`;
  }

  function policyText(t) {
    if (!t.decision && !t.rule) return '';
    const d = t.decision;
    const rule = t.rule || '';
    let text = '';
    if (d === 'ask') text = '等待你批准这次调用';
    else if (d === 'deny') text = '策略拒绝了这次调用';
    else if (rule === 'human:allow') text = '你批准了这次调用';
    else if (rule.startsWith('ai') || rule === 'auto' || rule === 'llm') text = '审批模型自动放行';
    else text = rule ? `策略放行（${rule}）` : '策略放行';
    const detail = t.reason ? `<br><span style="color:var(--ink-3)">${esc(t.reason)}</span>` : '';
    return `<strong>${esc(text)}</strong>${detail}`;
  }

  function roleCardHtml(r) {
    const map = { queued: '排队中', running: '运行中', settled: '已完成', failed: '失败', aborted: '已中止', budget_exceeded: '超出预算' };
    const st = map[r.status] || '已完成';
    return `<div class="role-card">
      <div class="role-head">${icon('agent', 14)}<span>${esc(r.role || '子代理')}</span><span class="role-task">${esc(r.task || '')}</span><span class="role-status">${esc(st)}${r.turns ? ` · ${r.turns} 轮` : ''}</span></div>
      ${r.report ? `<div class="role-report">${esc(r.report)}</div>` : ''}
    </div>`;
  }

  let streamRaf = 0;
  function scheduleStreamRender() {
    if (streamRaf) return;
    streamRaf = requestAnimationFrame(() => {
      streamRaf = 0;
      const s = active;
      if (!s) return;
      const slot = $('#stream-slot', s.conv);
      if (!slot) return;
      slot.innerHTML = streamHtml();
      if (s.follow) scrollToBottom(true);
    });
  }

  function onConvClick(e) {
    const s = active;
    if (!s) return;
    const t = e.target.closest('[data-tool-toggle]');
    if (t) {
      const id = t.getAttribute('data-tool-toggle');
      if (s.expandedTools.has(id)) s.expandedTools.delete(id);
      else s.expandedTools.add(id);
      const card = t.closest('.tool-card');
      if (card) {
        const open = s.expandedTools.has(id);
        card.classList.toggle('is-open', open);
        t.setAttribute('aria-expanded', open ? 'true' : 'false');
      }
      return;
    }
    const copy = e.target.closest('[data-copy-code]');
    if (copy) {
      const pre = copy.closest('.md-code, .file-content, .tool-section');
      const code = pre && pre.querySelector('pre code, pre');
      if (code) copyText(code.innerText || code.textContent || '').then(() => toast('已复制代码', 'success'));
      return;
    }
    const older = e.target.closest('[data-load-older]');
    if (older) { loadOlder(); return; }
    const sug = e.target.closest('[data-suggest]');
    if (sug) {
      const idx = Number(sug.getAttribute('data-suggest'));
      const sg = SUGGESTIONS[idx];
      if (sg) { s.draft = sg.prompt; const ta = $('#composer-text'); if (ta) { ta.value = sg.prompt; autoGrow(ta); ta.focus(); } saveDraftNow(); }
      return;
    }
    const edit = e.target.closest('[data-edit-msg]');
    if (edit) {
      const mid = edit.getAttribute('data-edit-msg');
      const msg = s.messages.find((m) => m.id === mid);
      if (!msg) return;
      const text = (msg.payload.content || []).filter((b) => b.type === 'text').map((b) => b.text).join('\n');
      promptDialog({
        title: '编辑消息并重新运行',
        description: '这条消息之后的内容会被丢弃，EMA 将根据修改后的内容重新开始。',
        value: text,
        multiline: true,
        confirmLabel: '重新运行',
      }).then((val) => {
        if (val == null || active !== s) return;
        const v = val.trim();
        if (!v) return;
        ws.send({
          op: 'edit_prompt', session_id: s.sid, message_id: mid, text: v,
          provider: s.model.provider, model: s.model.model,
          reasoning_effort: s.effortDirty ? (s.effort || '') : undefined,
        }).then(() => {
          if (active !== s) return;
          s.runGen++;
          s.running = true;
          s.stream = emptyStream();
          s.follow = true;
          reloadMessages().catch(() => {});
          renderTopbar(); renderComposer();
        }).catch((err) => toast(err.message || '编辑消息失败', 'error'));
      });
      return;
    }
    const openFiles = e.target.closest('[data-open-files]');
    if (openFiles) { openFilesDrawer(); return; }
    const retry = e.target.closest('[data-retry]');
    if (retry) { loadInitial(); }
  }

  // ---------- composer ----------
  function autoGrow(ta) {
    if (!ta) return;
    ta.style.height = 'auto';
    ta.style.height = Math.min(200, Math.max(26, ta.scrollHeight)) + 'px';
  }

  function saveDraftNow() {
    const s = active;
    if (!s || !s.session) return;
    if (!s.draftDirty) return;
    const text = s.draft;
    s.draftDirty = false;
    s.lastSavedDraft = text;
    api(`/sessions/${encodeURIComponent(s.sid)}/draft`, { method: 'PUT', body: { text } }).catch(() => {});
  }

  function renderComposer() {
    const s = active;
    if (!s || !s.composerEl) return;
    const el = s.composerEl;
    const prevTa = $('#composer-text', el);
    const hadFocus = prevTa && document.activeElement === prevTa;
    const selStart = hadFocus ? prevTa.selectionStart : null;
    const selEnd = hadFocus ? prevTa.selectionEnd : null;
    const value = prevTa ? prevTa.value : s.draft;

    const enterSends = !(s.config && s.config.config && s.config.config.web && s.config.config.web.enter_to_send === false);
    const cfgModel = s.config && s.config.config ? s.config.config.model : null;
    const modelName = s.model.model || (cfgModel && cfgModel.model) || '选择模型';
    const effortText = s.effortDirty ? effortLabel(s.effort) : (cfgModel && cfgModel.reasoning_effort ? effortLabel(cfgModel.reasoning_effort) : '默认');

    let pendingHtml = '';
    if (s.pendingSteers.length) {
      pendingHtml = `<div class="pending-list">${s.pendingSteers.map((p, i) => `
        <div class="pending-steer">
          <span class="pending-tag">排队中</span>
          <span class="pending-text" title="${esc(p.text)}">${esc(p.text)}</span>
          <button class="icon-btn sm" data-act="remove-steer" data-index="${i}" title="移除这条补充" aria-label="移除这条补充">${icon('x', 14)}</button>
        </div>`).join('')}</div>`;
    }

    let approvalHtml = '';
    const ap = s.pendingApproval;
    if (ap) {
      const preview = approvalPreview(ap);
      approvalHtml = `<div class="approval-bar" role="alertdialog" aria-label="等待批准的工具调用">
        <div class="approval-head">${icon('shieldAlert', 18)}<div>
          <div class="approval-title">EMA 请求执行 <code>${esc(ap.name)}</code>${ap.name && toolLabel(ap.name) !== ap.name ? ` · ${esc(toolLabel(ap.name))}` : ''}</div>
          ${ap.reason ? `<div class="approval-reason">${esc(ap.reason)}</div>` : `<div class="approval-reason">这次调用需要你确认后才会执行。</div>`}
        </div></div>
        <pre class="approval-cmd">${esc(preview)}</pre>
        <div class="approval-actions">
          <span class="hint">只对这一次调用生效</span>
          <button class="btn ghost sm" data-act="deny" ${s.approvalSending ? 'disabled' : ''}>拒绝</button>
          <button class="btn primary sm" data-act="approve" ${s.approvalSending ? 'disabled' : ''}>${s.approvalSending ? '<span class="spinner light" style="width:12px;height:12px"></span>' : icon('check', 14)} 允许一次</button>
        </div>
      </div>`;
    }

    const imagesHtml = s.images.length ? `<div class="composer-images">${s.images.map((im, i) => `
      <div class="composer-image"><img src="${esc(im.dataUrl)}" alt="待发送图片">
        <button type="button" data-act="remove-image" data-index="${i}" title="移除图片" aria-label="移除图片">${icon('x', 12)}</button>
      </div>`).join('')}</div>` : '';

    el.innerHTML = `
      ${pendingHtml}
      ${approvalHtml}
      <div class="composer">
        ${imagesHtml}
        <textarea id="composer-text" rows="1" placeholder="${s.running ? '补充说明，EMA 会在当前步骤结束后收到…' : '描述你想完成的事，或输入 / 查看指令…'}" aria-label="消息内容">${esc(value)}</textarea>
        <div class="composer-bar">
          <input type="file" id="composer-file" accept="image/*" multiple hidden>
          <button type="button" class="icon-btn sm" data-act="attach" title="添加图片" aria-label="添加图片">${icon('paperclip', 16)}</button>
          <button type="button" class="composer-chip" data-act="model" title="切换模型">${icon('model', 14)}<span class="chip-text">${esc(modelName)}</span>${icon('chevronDown', 12)}</button>
          <button type="button" class="composer-chip ${s.effortDirty ? 'is-on' : ''}" data-act="effort" title="推理强度">${icon('spark', 14)}<span>推理 ${esc(effortText)}</span>${icon('chevronDown', 12)}</button>
          <span class="spacer"></span>
          ${s.running ? `<button type="button" class="composer-stop" data-act="abort" ${s.aborting ? 'disabled' : ''}>${icon('stop', 13)} ${s.aborting ? '正在停止' : '停止'}</button>` : ''}
          <button type="button" class="composer-send" data-act="send" title="${s.running ? '发送补充' : '发送'}" aria-label="${s.running ? '发送补充' : '发送'}" ${s.sending || (!value.trim() && !s.images.length) ? 'disabled' : ''}>${s.running ? icon('send', 16) : icon('arrowUp', 17)}</button>
        </div>
      </div>
      <div class="composer-footnote">
        <span>${enterSends ? '<kbd>Enter</kbd> 发送 · <kbd>Shift</kbd> + <kbd>Enter</kbd> 换行' : '<kbd>Ctrl</kbd>/<kbd>⌘</kbd> + <kbd>Enter</kbd> 发送 · <kbd>Enter</kbd> 换行'}</span>
        <span>${s.images.length ? `${s.images.length} 张图片 · ` : ''}支持粘贴或拖入图片</span>
      </div>`;

    const ta = $('#composer-text', el);
    if (ta) {
      ta.value = value;
      autoGrow(ta);
      if (hadFocus) {
        ta.focus();
        try { ta.setSelectionRange(selStart, selEnd); } catch (_) {}
      }
    }
  }

  function approvalPreview(ap) {
    const input = ap.input;
    if (input && typeof input === 'object') {
      if (typeof input.command === 'string') return input.command;
      if (typeof input.path === 'string' && Object.keys(input).length === 1) return input.path;
      try { return JSON.stringify(input, null, 2); } catch (_) { return String(input); }
    }
    return input == null ? '' : String(input);
  }

  function onComposerClick(e) {
    const s = active;
    if (!s) return;
    const btn = e.target.closest('[data-act]');
    if (!btn) return;
    const act = btn.getAttribute('data-act');
    if (act === 'attach') {
      const f = $('#composer-file', s.composerEl);
      if (f) f.click();
    } else if (act === 'model') {
      openModelMenu(btn);
    } else if (act === 'effort') {
      openEffortMenu(btn);
    } else if (act === 'send') {
      sendFromComposer();
    } else if (act === 'abort') {
      abortRun();
    } else if (act === 'approve') {
      respondApproval(true);
    } else if (act === 'deny') {
      respondApproval(false);
    } else if (act === 'remove-image') {
      const idx = Number(btn.getAttribute('data-index'));
      s.images.splice(idx, 1);
      renderComposer();
    } else if (act === 'remove-steer') {
      const idx = Number(btn.getAttribute('data-index'));
      removeSteer(idx);
    }
  }

  function onComposerInput(e) {
    const s = active;
    if (!s || !e.target || e.target.id !== 'composer-text') return;
    const ta = e.target;
    s.draft = ta.value;
    s.draftDirty = ta.value !== s.lastSavedDraft;
    autoGrow(ta);
    const send = s.composerEl.querySelector('[data-act="send"]');
    if (send) send.disabled = s.sending || (!ta.value.trim() && !s.images.length);
    s.draftSaver();
  }

  function onComposerKeydown(e) {
    const s = active;
    if (!s || !e.target || e.target.id !== 'composer-text') return;
    if (e.key === 'Escape' && s.running) { /* let Esc close menus */ }
    if (e.key !== 'Enter' || e.isComposing || e.keyCode === 229) return;
    const enterSends = !(s.config && s.config.config && s.config.config.web && s.config.config.web.enter_to_send === false);
    const mod = e.metaKey || e.ctrlKey;
    if ((enterSends && !e.shiftKey && !mod) || (!enterSends && mod)) {
      e.preventDefault();
      sendFromComposer();
    }
  }

  function onComposerPaste(e) {
    const items = e.clipboardData && e.clipboardData.items;
    if (!items) return;
    const files = [];
    for (const it of items) {
      if (it.kind === 'file') {
        const f = it.getAsFile();
        if (f) files.push(f);
      }
    }
    if (files.some((f) => f.type.startsWith('image/'))) {
      e.preventDefault();
      handleFiles(files);
    }
  }

  function handleFiles(fileList) {
    const s = active;
    if (!s || !fileList) return;
    const files = Array.from(fileList).filter((f) => f.type.startsWith('image/'));
    if (!files.length) { toast('只能添加图片文件', 'error'); return; }
    const remaining = 4 - s.images.length;
    if (remaining <= 0) { toast('一次最多添加 4 张图片', 'error'); return; }
    if (files.length > remaining) toast(`最多再添加 ${remaining} 张图片，已忽略多余的`, 'info');
    files.slice(0, remaining).forEach((f) => {
      if (f.size > 8 * 1024 * 1024) { toast(`图片 ${f.name} 超过 8 MB，已跳过`, 'error'); return; }
      const reader = new FileReader();
      reader.onload = () => {
        if (active !== s) return;
        const url = String(reader.result || '');
        const m = url.match(/^data:([^;]+);base64,(.*)$/);
        if (!m) return;
        s.images.push({ mime: m[1], data: m[2], dataUrl: url });
        renderComposer();
      };
      reader.readAsDataURL(f);
    });
  }

  function sendFromComposer() {
    const s = active;
    if (!s || s.sending) return;
    const ta = $('#composer-text', s.composerEl);
    const text = (ta ? ta.value : s.draft).trim();
    if (s.running) {
      if (!text) return;
      sendSteer(text);
      return;
    }
    if (!text && !s.images.length) return;
    const images = s.images.slice();
    s.sending = true;
    renderComposer();
    const op = {
      op: 'prompt', session_id: s.sid, text, images: images.map((im) => ({ mime: im.mime, data: im.data })),
      provider: s.model.provider || undefined, model: s.model.model || undefined,
    };
    if (s.effortDirty) op.reasoning_effort = s.effort || '';
    ws.send(op).then(() => {
      if (active !== s) return;
      s.sending = false;
      s.runGen++;
      s.draftSaver.cancel();
      s.draft = '';
      s.draftDirty = false;
      s.lastSavedDraft = '';
      s.images = [];
      const currentTa = $('#composer-text', s.composerEl);
      if (currentTa) { currentTa.value = ''; autoGrow(currentTa); }
      const content = [];
      if (text) content.push({ type: 'text', text });
      for (const im of images) content.push({ type: 'image', mime: im.mime, data: im.data });
      s.messages.push({ id: 'local-' + uid(), created_at: Date.now(), payload: { kind: 'message', role: 'user', content }, _local: true });
      s.running = true;
      s.follow = true;
      s.stream = emptyStream();
      s.pendingApproval = null;
      s.waitingApproval = false;
      renderMessages();
      renderComposer();
      renderTopbar();
      scrollToBottom(true);
    }).catch((err) => {
      if (active !== s) return;
      s.sending = false;
      renderComposer();
      toast(err.message || '发送失败，请重试', 'error');
    });
  }

  function sendSteer(text) {
    const s = active;
    s.sending = true;
    renderComposer();
    ws.send({ op: 'steer', session_id: s.sid, text }).then(() => {
      if (active !== s) return;
      s.sending = false;
      s.pendingSteers.push({ text });
      s.draftSaver.cancel();
      s.draft = '';
      s.draftDirty = false;
      s.lastSavedDraft = '';
      const currentTa = $('#composer-text', s.composerEl);
      if (currentTa) { currentTa.value = ''; autoGrow(currentTa); }
      renderComposer();
      scrollToBottom(true);
    }).catch((err) => {
      if (active !== s) return;
      s.sending = false;
      renderComposer();
      toast(err.message || '发送补充失败', 'error');
    });
  }

  function removeSteer(index) {
    const s = active;
    if (!s) return;
    ws.send({ op: 'remove_steer', session_id: s.sid, index }).then(() => {
      if (active !== s) return;
      s.pendingSteers.splice(index, 1);
      renderComposer();
    }).catch((err) => toast(err.message || '移除失败', 'error'));
  }

  function abortRun() {
    const s = active;
    if (!s || s.aborting) return;
    s.aborting = true;
    renderComposer();
    ws.send({ op: 'abort', session_id: s.sid }).then(() => {
      if (active !== s) return;
      s.aborting = false;
      renderComposer();
    }).catch((err) => {
      if (active !== s) return;
      s.aborting = false;
      renderComposer();
      toast(err.message || '停止失败', 'error');
    });
  }

  function respondApproval(allow) {
    const s = active;
    if (!s || !s.pendingApproval || s.approvalSending) return;
    const callId = s.pendingApproval.call_id;
    s.approvalSending = true;
    renderComposer();
    ws.send({ op: 'approve', session_id: s.sid, call_id: callId, allow }).then(() => {
      if (active !== s) return;
      s.approvalSending = false;
      if (s.pendingApproval && s.pendingApproval.call_id === callId) {
        s.pendingApproval = null;
        s.waitingApproval = false;
      }
      const t = findTool(callId);
      if (t) t.status = allow ? 'running' : 'fail';
      renderTopbar();
      renderComposer();
      scheduleStreamRender();
    }).catch((err) => {
      if (active !== s) return;
      s.approvalSending = false;
      renderComposer();
      toast(err.message || '提交批准失败', 'error');
    });
  }

  // ---------- model / effort menus ----------
  function openModelMenu(anchor) {
    const s = active;
    if (!s) return;
    const cfg = s.config && s.config.config ? s.config.config.model : null;
    const providers = (cfg && cfg.providers) || {};
    const items = [];
    Object.keys(providers).forEach((pid) => {
      const p = providers[pid];
      items.push({ label: p.name || pid, header: true });
      (p.models || []).forEach((mid) => {
        items.push({
          label: mid, icon: 'model',
          selected: s.model.provider === pid && s.model.model === mid,
          onClick: () => selectModel(pid, mid),
        });
      });
    });
    if (!items.length) {
      const cur = (cfg && cfg.model) || '默认模型';
      items.push({ label: cur, icon: 'model', selected: true, onClick: () => {} });
    }
    items.push({ sep: true });
    items.push({ label: '配置模型提供方', icon: 'sliders', onClick: () => { E.app && E.app.navigate && E.app.navigate('#/models'); } });
    openMenu(anchor, items, { align: anchor.closest('.topbar') ? 'right' : 'left' });
  }

  function selectModel(provider, model) {
    const s = active;
    if (!s) return;
    s.model = { provider, model };
    renderTopbar();
    renderComposer();
    renderInspector();
    toast(`下一次运行将使用 ${model}`, 'info');
  }

  function openEffortMenu(anchor) {
    const s = active;
    if (!s) return;
    const items = [
      { label: '使用配置默认', icon: 'spark', selected: !s.effortDirty, onClick: () => { s.effortDirty = false; s.effort = s.config && s.config.config ? (s.config.config.model.reasoning_effort || null) : null; renderComposer(); renderInspector(); } },
      { sep: true },
    ];
    EFFORTS.forEach((ef) => {
      items.push({
        label: ef.label, icon: 'spark',
        selected: s.effortDirty && s.effort === ef.value,
        onClick: () => { s.effortDirty = true; s.effort = ef.value; renderComposer(); renderInspector(); },
      });
    });
    openMenu(anchor, items, { align: 'left' });
  }

  // ---------- session actions ----------
  function renameSession() {
    const s = active;
    if (!s || !s.session) return;
    promptDialog({
      title: '重命名会话',
      label: '会话标题',
      value: s.session.title || '',
      placeholder: '例如：修复登录超时问题',
      confirmLabel: '保存标题',
    }).then((val) => {
      if (val == null || active !== s) return;
      const title = val.trim();
      if (!title || title === (s.session.title || '')) return;
      api(`/sessions/${encodeURIComponent(s.sid)}`, { method: 'PATCH', body: { title } }).then((updated) => {
        if (active !== s) return;
        s.session = Object.assign({}, s.session, updated || { title });
        renderTopbar();
        renderInspector();
        E.app && E.app.refreshSessions && E.app.refreshSessions();
        toast('标题已更新', 'success');
      }).catch((err) => toast(err.message || '重命名失败', 'error'));
    });
  }

  function openSessionMenu(anchor) {
    const s = active;
    if (!s) return;
    openMenu(anchor, [
      { label: '重命名会话', icon: 'edit', onClick: renameSession },
      { label: '分叉为新会话', icon: 'fork', onClick: forkSession },
      { sep: true },
      { label: '导出为 HTML', icon: 'download', onClick: () => downloadExport('html') },
      { label: '导出为 JSONL', icon: 'download', onClick: () => downloadExport('pi-jsonl') },
      { sep: true },
      { label: '浏览工作区文件', icon: 'folder', onClick: openFilesDrawer },
      { label: '压缩上下文', icon: 'layers', onClick: compactSession, hint: '手动' },
      { sep: true },
      { label: '删除会话', icon: 'trash', danger: true, onClick: deleteSession },
    ], { align: 'right' });
  }

  function forkSession() {
    const s = active;
    if (!s) return;
    api(`/sessions/${encodeURIComponent(s.sid)}/fork`, { method: 'POST', body: {} }).then((created) => {
      if (active !== s) return;
      toast('已创建分支会话', 'success');
      E.app && E.app.refreshSessions && E.app.refreshSessions();
      if (created && created.id) E.app.navigate('#/chat/' + created.id);
    }).catch((err) => toast(err.message || '分叉失败', 'error'));
  }

  function downloadExport(format) {
    const s = active;
    if (!s) return;
    const a = document.createElement('a');
    a.href = `/api/sessions/${encodeURIComponent(s.sid)}/export?format=${encodeURIComponent(format)}`;
    a.download = '';
    document.body.appendChild(a);
    a.click();
    a.remove();
  }

  function compactSession() {
    const s = active;
    if (!s) return;
    if (s.running) { toast('当前正在运行，请等结束后再压缩上下文', 'error'); return; }
    confirmDialog({
      title: '压缩上下文',
      message: 'EMA 会把当前对话压缩成摘要，以释放上下文空间。原始消息仍保留在历史中。',
      confirmLabel: '开始压缩',
    }).then((ok) => {
      if (!ok || active !== s) return;
      ws.send({ op: 'compact', session_id: s.sid }).then(() => {
        if (active !== s) return;
        s.running = true;
        s.stream = emptyStream();
        renderTopbar();
        renderComposer();
        toast('正在压缩上下文…', 'info');
      }).catch((err) => toast(err.message || '压缩失败', 'error'));
    });
  }

  function deleteSession() {
    const s = active;
    if (!s) return;
    confirmDialog({
      title: '删除这个会话？',
      message: `“${(s.session && s.session.title) || '未命名会话'}”及其消息、工具记录都会被永久删除。`,
      confirmLabel: '删除会话',
      danger: true,
    }).then((ok) => {
      if (!ok || active !== s) return;
      api(`/sessions/${encodeURIComponent(s.sid)}`, { method: 'DELETE' }).then(() => {
        toast('会话已删除', 'success');
        E.app && E.app.refreshSessions && E.app.refreshSessions();
        E.app && E.app.navigate && E.app.navigate('#/');
      }).catch((err) => toast(err.message || '删除失败', 'error'));
    });
  }

  function toggleInspector() {
    const s = active;
    if (!s) return;
    s.inspectorOpen = !s.inspectorOpen;
    E.app && E.app.setInspectorOpen && E.app.setInspectorOpen(s.inspectorOpen);
    const btn = s.topbar && s.topbar.querySelector('[data-tb="inspector"]');
    if (btn) {
      btn.classList.toggle('is-active', s.inspectorOpen);
      btn.setAttribute('aria-pressed', s.inspectorOpen ? 'true' : 'false');
      const label = s.inspectorOpen ? '收起会话概览' : '展开会话概览';
      btn.title = label;
      btn.setAttribute('aria-label', label);
    }
  }

  // ---------- inspector ----------
  function renderInspector() {
    const s = active;
    if (!s || !s.inspector) return;
    const st = s.stats;
    const session = s.session;
    const cfg = s.config && s.config.config ? s.config.config.model : null;
    const ctxTokens = st ? st.context_tokens : 0;
    const ctxWindow = st ? st.context_window : 0;
    const ratio = ctxWindow > 0 ? Math.min(1, ctxTokens / ctxWindow) : 0;
    const pct = Math.round(ratio * 100);
    const fillCls = pct >= 88 ? 'is-hot' : pct >= 68 ? 'is-warn' : '';
    const modelName = s.model.model || (cfg && cfg.model) || '—';
    const providerName = s.model.provider || (cfg && cfg.provider) || '—';
    const effort = s.effortDirty ? s.effort : (cfg && cfg.reasoning_effort);
    const status = statusInfo(s);
    const hit = st ? Math.round((st.cache_hit_ratio || 0) * 100) : 0;

    s.inspector.innerHTML = `
      <div class="inspector-head">
        <h2>会话概览</h2>
        <button class="icon-btn sm inspector-close" data-insp="close" title="收起" aria-label="收起会话概览">${icon('x', 16)}</button>
      </div>

      <div class="insp-section">
        <div class="insp-title"><span>上下文占用</span><span class="insp-extra">${st ? fmtTokens(ctxTokens) + ' / ' + fmtTokens(ctxWindow) : ''}</span></div>
        <div class="insp-card">
          <div class="ctx-top">
            <div class="ctx-num">${st ? fmtNum(ctxTokens) : '—'}<small>tokens</small></div>
            <div class="ctx-ratio">${st ? pct + '%' : '—'}</div>
          </div>
          <div class="ctx-bar"><div class="ctx-fill ${fillCls}" style="width:${st ? pct : 0}%"></div></div>
          <div class="ctx-legend"><span>窗口 <strong>${st ? fmtTokens(ctxWindow) : '—'}</strong></span><span>${pct >= 88 ? '接近上限，建议压缩' : pct >= 68 ? '已使用较多' : '空间充足'}</span></div>
        </div>
      </div>

      <div class="insp-section">
        <div class="insp-title"><span>用量统计</span></div>
        <div class="stat-grid">
          <div class="stat-cell"><div class="stat-label">输入</div><div class="stat-val">${st ? fmtTokens(st.prompt_tokens) : '—'}</div></div>
          <div class="stat-cell"><div class="stat-label">输出</div><div class="stat-val">${st ? fmtTokens(st.completion_tokens) : '—'}</div></div>
          <div class="stat-cell"><div class="stat-label">缓存命中</div><div class="stat-val">${st ? hit + '<small>%</small>' : '—'}</div></div>
          <div class="stat-cell"><div class="stat-label">对话轮次</div><div class="stat-val">${s.loop && s.loop.turn ? s.loop.turn : (session ? '—' : '—')}</div></div>
        </div>
      </div>

      <div class="insp-section">
        <div class="insp-title"><span>当前运行</span></div>
        <div class="insp-card">
          <div class="kv-list">
            <div class="kv"><span class="k">状态</span><span class="v">${esc(status.text)}</span></div>
            <div class="kv"><span class="k">模型</span><span class="v mono">${esc(modelName)}</span></div>
            <div class="kv"><span class="k">提供方</span><span class="v mono">${esc(providerName)}</span></div>
            <div class="kv"><span class="k">推理强度</span><span class="v">${effort ? esc(effortLabel(effort)) : '默认'}</span></div>
            <div class="kv"><span class="k">工作区</span><span class="v mono" title="${session ? esc(session.cwd) : ''}">${session ? esc(shortenPath(session.cwd, 34)) : '—'}</span></div>
            <div class="kv"><span class="k">创建时间</span><span class="v">${session ? esc(fmtDate(session.created_at)) : '—'}</span></div>
          </div>
        </div>
      </div>

      <div class="insp-section">
        <div class="insp-title"><span>会话 ID</span></div>
        <div class="insp-card" style="gap:6px">
          <div class="kv"><span class="v mono" style="text-align:left;overflow-wrap:anywhere">${esc(s.sid)}</span></div>
          <div><button class="btn subtle sm" data-insp="copy-id">${icon('copy', 13)} 复制会话 ID</button></div>
        </div>
      </div>

      <div class="insp-section">
        <div class="insp-title"><span>操作</span></div>
        <div class="insp-actions">
          <button class="insp-action" data-insp="files">${icon('folder', 15)} 浏览工作区文件</button>
          <button class="insp-action" data-insp="fork">${icon('fork', 15)} 分叉为新会话</button>
          <button class="insp-action" data-insp="compact">${icon('layers', 15)} 压缩上下文</button>
          <button class="insp-action" data-insp="export-html">${icon('download', 15)} 导出为 HTML</button>
          <button class="insp-action" data-insp="export-jsonl">${icon('download', 15)} 导出为 JSONL</button>
          <button class="insp-action" data-insp="rename">${icon('edit', 15)} 重命名会话</button>
          <button class="insp-action danger" data-insp="delete">${icon('trash', 15)} 删除会话</button>
        </div>
        <div class="insp-note">模型与推理强度只影响接下来的运行，不会改动全局配置。</div>
      </div>`;

    s.inspector.querySelectorAll('[data-insp]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const act = btn.getAttribute('data-insp');
        if (act === 'close') { s.inspectorOpen = false; E.app && E.app.setInspectorOpen && E.app.setInspectorOpen(false); renderTopbar(); }
        else if (act === 'copy-id') copyText(s.sid).then(() => toast('已复制会话 ID', 'success'));
        else if (act === 'files') openFilesDrawer();
        else if (act === 'fork') forkSession();
        else if (act === 'compact') compactSession();
        else if (act === 'export-html') downloadExport('html');
        else if (act === 'export-jsonl') downloadExport('pi-jsonl');
        else if (act === 'rename') renameSession();
        else if (act === 'delete') deleteSession();
      });
    });
  }

  // ---------- files drawer ----------
  const LANG_BY_EXT = {
    js: 'javascript', mjs: 'javascript', cjs: 'javascript', jsx: 'javascript',
    ts: 'typescript', tsx: 'typescript', rs: 'rust', py: 'python', rb: 'ruby',
    go: 'go', java: 'java', kt: 'kotlin', c: 'c', h: 'c', cc: 'cpp', cpp: 'cpp', hpp: 'cpp',
    cs: 'csharp', php: 'php', swift: 'swift', sh: 'bash', bash: 'bash', zsh: 'bash',
    json: 'json', jsonl: 'json', toml: 'ini', ini: 'ini', yaml: 'yaml', yml: 'yaml',
    md: 'markdown', markdown: 'markdown', html: 'xml', htm: 'xml', xml: 'xml', svg: 'xml',
    css: 'css', scss: 'scss', less: 'less', sql: 'sql', vue: 'xml', svelte: 'xml',
    txt: 'plaintext', log: 'plaintext', gitignore: 'plaintext', dockerfile: 'dockerfile',
  };
  function langOf(path) {
    const name = basename(path).toLowerCase();
    if (name === 'dockerfile') return 'dockerfile';
    const idx = name.lastIndexOf('.');
    if (idx < 0) return 'plaintext';
    return LANG_BY_EXT[name.slice(idx + 1)] || 'plaintext';
  }
  function fileIcon(entry) {
    if (entry.is_dir) return 'folder';
    const mime = entry.mime || '';
    if (mime.startsWith('image/')) return 'image';
    const ext = (entry.name.split('.').pop() || '').toLowerCase();
    if (['md', 'txt', 'rst'].includes(ext)) return 'fileText';
    if (['zip', 'gz', 'tar', '7z', 'rar', 'wasm', 'bin', 'pdf'].includes(ext)) return 'archive';
    return 'code';
  }

  function openFilesDrawer() {
    const s = active;
    if (!s || !s.session) return;
    if (s.filesCleanup) { s.filesCleanup(); s.filesCleanup = null; }
    const fs = {
      path: '', entries: [], filter: '', selected: null, preview: null,
      previewLoading: false, previewError: null, edit: false, editContent: '',
      diff: null, diffLoading: false, listLoading: false, listError: null,
      uploadInput: null,
    };
    s.filesOpen = true;

    const overlay = document.createElement('div');
    overlay.className = 'drawer-overlay';
    overlay.innerHTML = `
      <div class="drawer" role="dialog" aria-modal="true" aria-label="工作区文件">
        <div class="drawer-head">
          ${icon('folder', 18)}
          <h2>工作区文件</h2>
          <span class="path" id="fs-cwd" title="${esc(s.session.cwd)}">${esc(s.session.cwd)}</span>
          <button class="icon-btn" data-fs="close" title="关闭" aria-label="关闭文件面板">${icon('x', 18)}</button>
        </div>
        <div class="drawer-body">
          <div class="file-side">
            <div class="file-side-bar">
              <button class="icon-btn sm" data-fs="up" title="上一级目录" aria-label="上一级目录">${icon('arrowUp', 15)}</button>
              <input class="input" id="fs-filter" placeholder="筛选当前目录" autocomplete="off" aria-label="筛选当前目录">
            </div>
            <div style="display:flex;align-items:center;gap:2px;padding:0 10px 8px">
              <button class="btn subtle sm" data-fs="new-file" title="新建文件">${icon('filePlus', 14)} 新建文件</button>
              <button class="btn subtle sm" data-fs="new-folder" title="新建文件夹">${icon('folderPlus', 14)} 文件夹</button>
              <button class="icon-btn sm" data-fs="upload" title="上传文件" aria-label="上传文件" style="margin-left:auto">${icon('upload', 15)}</button>
              <input type="file" id="fs-upload-input" multiple hidden>
            </div>
            <div class="file-list" id="fs-list"></div>
          </div>
          <div class="file-view" id="fs-view"></div>
        </div>
      </div>`;
    document.body.appendChild(overlay);
    s.filesCleanup = () => {
      document.removeEventListener('keydown', onKey);
      overlay.remove();
      s.filesOpen = false;
      s.filesCleanup = null;
    };

    const listEl = $('#fs-list', overlay);
    const viewEl = $('#fs-view', overlay);
    const cwdEl = $('#fs-cwd', overlay);
    const filterEl = $('#fs-filter', overlay);
    const upBtn = overlay.querySelector('[data-fs="up"]');

    const onKey = (e) => {
      if (e.key === 'Escape' && !document.querySelector('.modal-overlay')) {
        e.preventDefault();
        s.filesCleanup && s.filesCleanup();
      }
    };
    document.addEventListener('keydown', onKey);
    requestAnimationFrame(() => overlay.classList.add('is-in'));

    function close() { s.filesCleanup && s.filesCleanup(); }

    function renderList() {
      cwdEl.textContent = '/' + fs.path;
      cwdEl.title = s.session.cwd + (fs.path ? '/' + fs.path : '');
      upBtn.disabled = !fs.path;
      if (fs.listError) {
        listEl.innerHTML = `<div class="empty-state" style="padding:24px 12px"><p style="margin-bottom:10px">${esc(fs.listError.message || '读取目录失败')}</p><button class="btn ghost sm" data-fs="refresh">重试</button></div>`;
        return;
      }
      if (fs.listLoading && !fs.entries.length) {
        listEl.innerHTML = `<div class="loading-block" style="padding:28px 10px"><span class="spinner"></span>读取目录…</div>`;
        return;
      }
      const q = fs.filter.trim().toLowerCase();
      const list = fs.entries.filter((e) => !q || e.name.toLowerCase().includes(q));
      if (!list.length) {
        listEl.innerHTML = `<div class="empty-state" style="padding:28px 12px"><p>${q ? '没有匹配的文件' : '这个目录是空的'}</p>${!q ? '<button class="btn ghost sm" data-fs="new-file">新建文件</button>' : ''}</div>`;
        return;
      }
      listEl.innerHTML = list.map((e) => `
        <div class="file-row ${e.is_dir ? 'is-dir' : ''} ${fs.selected === e.path ? 'is-selected' : ''}" data-fs-entry="${esc(e.path)}" data-dir="${e.is_dir ? '1' : '0'}" title="${esc(e.path)}">
          ${icon(fileIcon(e), 15)}
          <span class="fname">${esc(e.name)}</span>
          ${e.is_dir ? '' : `<span class="fsize">${esc(E.fmtBytes(e.size))}</span>`}
        </div>`).join('');
    }

    function renderView() {
      if (!fs.selected) {
        viewEl.innerHTML = `<div class="file-empty">${icon('folder', 38)}<div><strong style="color:var(--ink-2)">浏览工作区文件</strong><div style="margin-top:4px">从左侧选择一个文件查看内容，或新建、上传文件。</div></div></div>`;
        return;
      }
      const p = fs.preview;
      const ext = langOf(fs.selected);
      let bar = '';
      let body = '';

      if (fs.edit) {
        bar = `<div class="file-view-bar">
          <span class="file-view-path">${esc(fs.selected)}</span>
          <span class="badge brass">编辑中</span>
          <button class="btn ghost sm" data-fs="cancel-edit">取消</button>
          <button class="btn primary sm" data-fs="save">${icon('check', 13)} 保存更改</button>
        </div>`;
        body = `<textarea class="file-editor" id="fs-editor" spellcheck="false" aria-label="编辑文件内容">${esc(fs.editContent)}</textarea>`;
        viewEl.innerHTML = bar + `<div class="file-content" style="display:flex">${body}</div>`;
        const ed = $('#fs-editor', viewEl);
        if (ed) {
          ed.addEventListener('input', () => { fs.editContent = ed.value; });
          ed.focus();
        }
        return;
      }

      if (fs.diffLoading) {
        viewEl.innerHTML = `<div class="loading-block"><span class="spinner"></span>正在比较差异…</div>`;
        return;
      }
      if (fs.diff) {
        const d = fs.diff;
        const note = d.status === 'tracked' ? '与 HEAD 的差异' : d.status === 'untracked' ? '未跟踪的新文件' : d.status === 'not_git' ? '当前目录不在 Git 仓库中，显示文件内容' : '二进制文件无法比较';
        let diffBody = '';
        if (d.status === 'binary') {
          diffBody = `<div class="file-empty">${icon('archive', 38)}<div>${esc(note)}</div></div>`;
        } else if (!d.unified) {
          diffBody = `<div class="file-empty">${icon('diff', 38)}<div>没有差异</div></div>`;
        } else {
          const lines = d.unified.split('\n').map((line) => {
            let cls = '';
            if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ') || line.startsWith('index ') || line.startsWith('new file') || line.startsWith('deleted file')) cls = 'diff-meta';
            else if (line.startsWith('@@')) cls = 'diff-hunk';
            else if (line.startsWith('+')) cls = 'diff-add';
            else if (line.startsWith('-')) cls = 'diff-del';
            return `<span class="diff-line ${cls}">${esc(line) || ' '}</span>`;
          }).join('');
          diffBody = `<pre>${lines}</pre>`;
        }
        viewEl.innerHTML = `<div class="file-view-bar">
            <span class="file-view-path">${esc(fs.selected)}</span>
            <span class="badge ${d.status === 'tracked' ? 'blue' : d.status === 'untracked' ? 'pine' : ''}">${esc(note)}</span>
            <button class="btn ghost sm" data-fs="diff">${icon('fileText', 13)} 查看文件</button>
            <button class="icon-btn sm" data-fs="download" title="下载文件" aria-label="下载文件">${icon('download', 15)}</button>
            <button class="icon-btn sm" data-fs="delete" title="删除文件" aria-label="删除文件">${icon('trash', 15)}</button>
          </div>
          <div class="file-content file-diff">${diffBody}</div>`;
        return;
      }

      if (fs.previewError) {
        viewEl.innerHTML = `<div class="file-view-bar"><span class="file-view-path">${esc(fs.selected)}</span><button class="icon-btn sm" data-fs="close-preview" title="关闭预览" aria-label="关闭预览">${icon('x', 15)}</button></div>
          <div class="error-block" style="margin:18px">${icon('alert', 18)}<div><div>${esc(fs.previewError.message || '读取文件失败')}</div><button class="btn ghost sm" data-fs="retry-preview" style="margin-top:8px">重试</button></div></div>`;
        return;
      }
      if (fs.previewLoading || !p) {
        viewEl.innerHTML = `<div class="loading-block"><span class="spinner"></span>读取文件…</div>`;
        return;
      }

      const stat = p.stat || {};
      const isText = p.kind === 'text';
      bar = `<div class="file-view-bar">
        <span class="file-view-path" title="${esc(stat.path || fs.selected)}">${esc(fs.selected)}</span>
        <span class="badge mono">${esc(E.fmtBytes(stat.size || 0))}</span>
        ${stat.modified_ms ? `<span class="badge">${esc(fmtRelative(stat.modified_ms))}</span>` : ''}
        ${isText ? `<button class="btn ghost sm" data-fs="edit" title="编辑文件">${icon('edit', 13)} 编辑</button>` : ''}
        ${isText ? `<button class="btn ghost sm" data-fs="diff" title="查看差异">${icon('diff', 13)} 差异</button>` : ''}
        <button class="icon-btn sm" data-fs="download" title="下载文件" aria-label="下载文件">${icon('download', 15)}</button>
        <button class="icon-btn sm" data-fs="delete" title="删除文件" aria-label="删除文件">${icon('trash', 15)}</button>
      </div>`;

      if (p.kind === 'image' && p.data_url) {
        body = `<div class="file-image-wrap"><img src="${esc(p.data_url)}" alt="${esc(basename(fs.selected))}"></div>`;
      } else if (p.kind === 'image' && p.truncated) {
        body = `<div class="file-empty">${icon('image', 38)}<div>图片超过 4 MB，无法在这里预览。</div><button class="btn ghost sm" data-fs="download">下载图片</button></div>`;
      } else if (p.kind === 'binary') {
        body = `<div class="file-empty">${icon('archive', 38)}<div>这是二进制文件，无法以文本方式预览。</div><button class="btn ghost sm" data-fs="download">${icon('download', 14)} 下载文件</button></div>`;
      } else {
        const text = p.text || '';
        const highlighted = text.length <= 400000 ? highlightToHtml(text, ext) : esc(text);
        body = `<div class="file-content">
          ${p.truncated ? `<div class="tool-policy">${icon('info', 14)}<div>文件较大，这里只显示开头 256 KB。保存更改会覆盖整个文件，建议下载后编辑。</div></div>` : ''}
          <pre><code class="hljs">${highlighted}</code></pre>
        </div>`;
      }
      viewEl.innerHTML = bar + body;
    }

    async function loadDir(path) {
      fs.path = path || '';
      fs.listLoading = true;
      fs.listError = null;
      renderList();
      try {
        const res = await api(`/files?session_id=${encodeURIComponent(s.sid)}&path=${encodeURIComponent(fs.path)}&op=list`);
        if (!overlay.isConnected) return;
        fs.entries = res.entries || [];
        fs.listLoading = false;
        renderList();
      } catch (err) {
        if (!overlay.isConnected) return;
        fs.listLoading = false;
        fs.listError = err;
        renderList();
      }
    }

    async function loadPreview(path) {
      fs.selected = path;
      fs.edit = false;
      fs.diff = null;
      fs.preview = null;
      fs.previewError = null;
      fs.previewLoading = true;
      renderList();
      renderView();
      try {
        const res = await api(`/files?session_id=${encodeURIComponent(s.sid)}&path=${encodeURIComponent(path)}&op=read`);
        if (!overlay.isConnected || fs.selected !== path) return;
        fs.preview = res;
        fs.previewLoading = false;
        renderView();
      } catch (err) {
        if (!overlay.isConnected || fs.selected !== path) return;
        fs.previewLoading = false;
        fs.previewError = err;
        renderView();
      }
    }

    async function loadDiff() {
      if (!fs.selected) return;
      fs.diffLoading = true;
      renderView();
      try {
        const res = await api(`/files/diff?session_id=${encodeURIComponent(s.sid)}&path=${encodeURIComponent(fs.selected)}`);
        if (!overlay.isConnected) return;
        fs.diff = res;
        fs.diffLoading = false;
        renderView();
      } catch (err) {
        if (!overlay.isConnected) return;
        fs.diffLoading = false;
        renderView();
        toast(err.message || '读取差异失败', 'error');
      }
    }

    function saveFile() {
      if (!fs.selected || !fs.preview) return;
      const content = fs.editContent;
      api('/files/write', { method: 'POST', body: { session_id: s.sid, path: fs.selected, content } }).then(() => {
        if (!overlay.isConnected) return;
        fs.preview = Object.assign({}, fs.preview, { text: content, kind: 'text', stat: Object.assign({}, fs.preview.stat, { size: new Blob([content]).size, modified_ms: Date.now() }) });
        fs.edit = false;
        renderView();
        loadDir(fs.path);
        toast('文件已保存', 'success');
      }).catch((err) => toast(err.message || '保存失败', 'error'));
    }

    function deleteSelected() {
      if (!fs.selected) return;
      const target = fs.selected;
      const isDir = false;
      confirmDialog({
        title: '删除文件？',
        message: `“${target}”将被永久删除。`,
        confirmLabel: '删除文件',
        danger: true,
      }).then((ok) => {
        if (!ok || !overlay.isConnected) return;
        api('/files/delete', { method: 'POST', body: { session_id: s.sid, paths: [target], recursive: true } }).then(() => {
          if (!overlay.isConnected) return;
          fs.selected = null;
          fs.preview = null;
          fs.diff = null;
          fs.edit = false;
          renderList();
          renderView();
          loadDir(fs.path);
          toast('文件已删除', 'success');
        }).catch((err) => toast(err.message || '删除失败', 'error'));
      });
    }

    overlay.addEventListener('click', (e) => {
      if (e.target === overlay) { close(); return; }
      const entry = e.target.closest('[data-fs-entry]');
      if (entry) {
        const p = entry.getAttribute('data-fs-entry');
        if (entry.getAttribute('data-dir') === '1') {
          fs.selected = null; fs.preview = null; fs.diff = null; fs.edit = false;
          fs.filter = ''; if (filterEl) filterEl.value = '';
          renderView();
          loadDir(p);
        } else {
          loadPreview(p);
        }
        return;
      }
      const btn = e.target.closest('[data-fs]');
      if (!btn) return;
      const act = btn.getAttribute('data-fs');
      if (act === 'close') close();
      else if (act === 'refresh') loadDir(fs.path);
      else if (act === 'up') {
        if (!fs.path) return;
        const i = fs.path.lastIndexOf('/');
        const parent = i > 0 ? fs.path.slice(0, i) : '';
        fs.filter = ''; if (filterEl) filterEl.value = '';
        loadDir(parent);
      } else if (act === 'new-file') {
        promptDialog({ title: '新建文件', label: '文件名', placeholder: '例如 notes.md', confirmLabel: '创建文件' }).then((val) => {
          if (val == null || !overlay.isConnected) return;
          const name = val.trim();
          if (!name || name.includes('/') || name.includes('\\')) { if (name) toast('文件名不能包含路径分隔符', 'error'); return; }
          const path = fs.path ? fs.path + '/' + name : name;
          api('/files/write', { method: 'POST', body: { session_id: s.sid, path, content: '' } }).then(() => {
            if (!overlay.isConnected) return;
            toast('已创建文件', 'success');
            loadDir(fs.path);
            loadPreview(path);
          }).catch((err) => toast(err.message || '创建失败', 'error'));
        });
      } else if (act === 'new-folder') {
        promptDialog({ title: '新建文件夹', label: '文件夹名称', placeholder: '例如 docs', confirmLabel: '创建文件夹' }).then((val) => {
          if (val == null || !overlay.isConnected) return;
          const name = val.trim();
          if (!name || name.includes('/') || name.includes('\\')) { if (name) toast('文件夹名称不能包含路径分隔符', 'error'); return; }
          const path = fs.path ? fs.path + '/' + name : name;
          api('/files/mkdir', { method: 'POST', body: { session_id: s.sid, path } }).then(() => {
            if (!overlay.isConnected) return;
            toast('已创建文件夹', 'success');
            loadDir(fs.path);
          }).catch((err) => toast(err.message || '创建失败', 'error'));
        });
      } else if (act === 'upload') {
        const input = $('#fs-upload-input', overlay);
        if (input) input.click();
      } else if (act === 'edit') {
        if (!fs.preview || fs.preview.kind !== 'text') return;
        fs.editContent = fs.preview.text || '';
        fs.edit = true;
        fs.diff = null;
        renderView();
      } else if (act === 'cancel-edit') {
        fs.edit = false;
        renderView();
      } else if (act === 'save') {
        saveFile();
      } else if (act === 'diff') {
        if (fs.diff) { fs.diff = null; renderView(); }
        else loadDiff();
      } else if (act === 'download') {
        if (!fs.selected) return;
        const a = document.createElement('a');
        a.href = `/api/files/download?session_id=${encodeURIComponent(s.sid)}&path=${encodeURIComponent(fs.selected)}`;
        a.download = '';
        document.body.appendChild(a);
        a.click();
        a.remove();
      } else if (act === 'delete') {
        deleteSelected();
      } else if (act === 'close-preview') {
        fs.selected = null; fs.preview = null; fs.diff = null; fs.previewError = null;
        renderList(); renderView();
      } else if (act === 'retry-preview') {
        if (fs.selected) loadPreview(fs.selected);
      }
    });

    if (filterEl) {
      filterEl.addEventListener('input', () => { fs.filter = filterEl.value; renderList(); });
    }
    const uploadInput = $('#fs-upload-input', overlay);
    if (uploadInput) {
      uploadInput.addEventListener('change', () => {
        const files = Array.from(uploadInput.files || []);
        uploadInput.value = '';
        if (!files.length) return;
        const fd = new FormData();
        fd.append('path', fs.path);
        files.forEach((f) => fd.append('file', f));
        toast(`正在上传 ${files.length} 个文件…`, 'info');
        api(`/files/upload?session_id=${encodeURIComponent(s.sid)}&overwrite=true`, { method: 'POST', body: fd })
          .then(() => {
            if (!overlay.isConnected) return;
            toast(`已上传 ${files.length} 个文件`, 'success');
            loadDir(fs.path);
          })
          .catch((err) => toast(err.message || '上传失败', 'error'));
      });
    }

    renderView();
    loadDir('');
  }

  window.EMA = window.EMA || {};
  E.chat = { mount, unmount };
})();
