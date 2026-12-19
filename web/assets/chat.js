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

  // Normalize a persisted/restored "send after this run" queue. Malformed
  // entries are dropped instead of breaking the pending list.
  function normalizeQueuedAfterRun(list) {
    if (!Array.isArray(list)) return [];
    return list
      .filter((q) => q && typeof q === 'object')
      .map((q) => ({
        text: typeof q.text === 'string' ? q.text : '',
        images: Array.isArray(q.images)
          ? q.images.filter((im) => im && im.mime && im.data).map((im) => ({ mime: im.mime, data: im.data }))
          : [],
      }))
      .filter((q) => q.text.trim() || q.images.length);
  }

  function createState(sid) {
    return {
      sid,
      ready: false,
      session: null,
      messages: [],
      hasMore: false,
      loadingOlder: false,
      olderFailedAt: 0,
      jumpingBottom: false,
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
      queuedAfterRun: [],
      queuedSave: null,
      queuedRev: 0,
      queuedDirty: false,
      approvalChimed: new Set(),
      aborting: false,
      sending: false,
      follow: true,
      lastSeq: 0,
      snapshotRunning: false,
      runGen: 0,
      expandedTools: new Set(),
      collapsedTools: new Set(),
      editingMsgId: null,
      error: null,
      inspectorOpen: false,
      filesOpen: false,
      roles: [],
      rolesLoaded: false,
      roleDeepLink: null,
      roleDeepLinkDone: false,
      rolePanel: null,
      roleView: null,
      roleOverlay: null,
      roleWindowCleanup: null,
      childSubs: new Set(),
      teardown: [],
    };
  }

  let active = null;

  // ---------- mounting ----------
  function mount(container, topbar, sid, query) {
    unmount();
    const state = createState(sid);
    state.roleDeepLink = query && query.role ? String(query.role) : null;
    state.inspectorOpen = !!(window.matchMedia && window.matchMedia('(min-width: 1081px)').matches);
    active = state;

    container.innerHTML = `
      <div class="chat-view">
        <section class="chat-col">
          <div class="conv-area">
            <div class="conv-scroll" id="conv-scroll" tabindex="-1">
              <div class="conv-inner" id="conv-inner">
                <div class="loading-block"><span class="spinner"></span>正在打开会话…</div>
              </div>
            </div>
            <button type="button" class="scroll-bottom" id="scroll-bottom" data-act="scroll-bottom" title="回到底部" aria-label="回到底部">${icon('arrowDown', 15)}<span>回到底部</span></button>
          </div>
          <div class="composer-wrap"><div class="composer-inner" id="composer-inner"></div></div>
        </section>
        <aside class="inspector" id="inspector" aria-label="会话概览"></aside>
      </div>`;
    state.topbar = topbar;
    state.scroll = $('#conv-scroll', container);
    state.conv = $('#conv-inner', container);
    state.scrollBottomBtn = $('#scroll-bottom', container);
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

    // auto-follow tracking + lazy loading of older messages + back-to-bottom button
    state.onScroll = () => {
      const el = state.scroll;
      if (!el) return;
      const near = el.scrollHeight - el.scrollTop - el.clientHeight < 90;
      state.follow = near;
      if (state.jumpingBottom) {
        // wait for jumpToBottom's finish() so a mid-flight scroll frame does
        // not re-show the button or kick off an older-page fetch
      } else {
        updateScrollBottom(state);
      }
      maybeAutoLoadOlder(state);
    };
    state.scroll.addEventListener('scroll', state.onScroll, { passive: true });
    state.teardown.push(() => state.scroll && state.scroll.removeEventListener('scroll', state.onScroll));
    if (state.scrollBottomBtn) {
      state.onScrollBottomClick = () => jumpToBottom();
      state.scrollBottomBtn.addEventListener('click', state.onScrollBottomClick);
      state.teardown.push(() => state.scrollBottomBtn && state.scrollBottomBtn.removeEventListener('click', state.onScrollBottomClick));
    }

    state.conv.addEventListener('click', (e) => onConvClick(e));
    state.onConvKeydown = (e) => {
      if (e.key !== 'Enter' && e.key !== ' ') return;
      const card = e.target && e.target.closest ? e.target.closest('[data-role-run]') : null;
      if (card) { e.preventDefault(); openRolePanel(card.getAttribute('data-role-run')); }
    };
    state.conv.addEventListener('keydown', state.onConvKeydown);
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
    try {
      for (const cid of s.childSubs) {
        if (cid && cid !== s.sid && ws.connected) ws.unsubscribe(cid);
      }
      s.childSubs.clear();
    } catch (_) {}
    if (s.roleWindowCleanup) s.roleWindowCleanup();
    if (s.filesCleanup) s.filesCleanup();
    if (s.inspectorClose) s.inspectorClose();
    if (s.jumpTimer) clearTimeout(s.jumpTimer);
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
      const [detail, stats, msgs, roleRows] = await Promise.all([
        api(`/sessions/${encodeURIComponent(s.sid)}`),
        api(`/sessions/${encodeURIComponent(s.sid)}/stats`).catch(() => null),
        api(`/sessions/${encodeURIComponent(s.sid)}/messages?limit=51`).catch(() => null),
        api(`/roles?session_id=${encodeURIComponent(s.sid)}&limit=100`).catch(() => null),
      ]);
      if (active !== s) return;
      const sess = detail.session || detail;
      if (sess && sess.kind === 'role' && sess.parent_session_id) {
        if (E.app && E.app.navigate) E.app.navigate('#/chat/' + encodeURIComponent(sess.parent_session_id) + '?role=' + encodeURIComponent(s.sid));
        return;
      }
      s.session = sess;
      s.status = detail.status || null;
      if (!s.ready) {
        s.running = !!(detail.status && detail.status.status === 'running');
        if (detail.status && detail.status.loop_state) s.loop = detail.status.loop_state;
      }
      s.stats = stats;
      if (Array.isArray(roleRows)) applyRoleRows(s, roleRows);
      else s.rolesLoaded = true;
      if (msgs) {
        const rows = Array.isArray(msgs) ? msgs : (msgs.messages || []);
        const more = rows.length > 50;
        if (!s.ready) s.messages = more ? rows.slice(-50) : rows;
        s.hasMore = more;
      }
      if (!s.ready) {
        try {
          const queued = await api(`/sessions/${encodeURIComponent(s.sid)}/queued`);
          if (active === s && !s.ready && queued && Array.isArray(queued.items)) {
            s.queuedAfterRun = normalizeQueuedAfterRun(queued.items);
          }
        } catch (_) {}
      }
      await loadConfig();
      if (active !== s) return;
      await loadAudit();
      if (active !== s) return;
      renderAll();
      maybeOpenDeepLinkRole(s);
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

  function olderSentinelInner(s) {
    if (s.loadingOlder) return '<span class="spinner" style="width:12px;height:12px"></span><span>正在加载更早消息…</span>';
    return '<span>向上滚动加载更早消息</span>';
  }

  function updateOlderIndicator(s) {
    if (!s || !s.conv) return;
    const el = $('[data-older-sentinel]', s.conv);
    if (el) el.innerHTML = olderSentinelInner(s);
  }

  function maybeAutoLoadOlder(s) {
    if (!s || active !== s || !s.ready || s.jumpingBottom) return;
    const el = s.scroll;
    if (!el || !s.hasMore || s.loadingOlder || !s.messages.length) return;
    if (Date.now() - (s.olderFailedAt || 0) < 1200) return;
    // Load when the user scrolls near the top, or when the viewport is not
    // filled yet (short history in a tall window).
    const nearTop = el.scrollTop < 140;
    const notFilled = el.scrollHeight <= el.clientHeight + 40;
    if (nearTop || notFilled) loadOlder();
  }

  function updateScrollBottom(s) {
    if (!s || !s.scrollBottomBtn || s.jumpingBottom) return;
    const el = s.scroll;
    if (!el || (!s.ready && !s.messages.length)) {
      s.scrollBottomBtn.classList.remove('is-visible');
      s.scrollBottomBtn.setAttribute('aria-hidden', 'true');
      return;
    }
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const show = dist > 120;
    s.scrollBottomBtn.classList.toggle('is-visible', show);
    s.scrollBottomBtn.setAttribute('aria-hidden', show ? 'false' : 'true');
  }

  function jumpToBottom() {
    const s = active;
    if (!s || !s.scroll) return;
    const el = s.scroll;
    s.follow = true;
    s.jumpingBottom = true;
    if (s.scrollBottomBtn) {
      s.scrollBottomBtn.classList.remove('is-visible');
      s.scrollBottomBtn.setAttribute('aria-hidden', 'true');
    }
    try { el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' }); }
    catch (_) { el.scrollTop = el.scrollHeight; }
    const finish = () => {
      if (active !== s) return;
      // Smooth scrolling can be interrupted (layout changes, another render);
      // make sure we really land at the bottom before re-enabling tracking.
      if (el.scrollHeight - el.scrollTop - el.clientHeight > 4) el.scrollTop = el.scrollHeight;
      s.follow = true;
      s.jumpingBottom = false;
      updateScrollBottom(s);
    };
    s.jumpTimer && clearTimeout(s.jumpTimer);
    s.jumpTimer = setTimeout(finish, 520);
  }

  function loadOlder() {
    const s = active;
    if (!s || s.loadingOlder || !s.hasMore || !s.messages.length) return;
    s.loadingOlder = true;
    updateOlderIndicator(s);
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
        s.olderFailedAt = 0;
        renderMessages(true);
        el.scrollTop = prevTop + (el.scrollHeight - prevH);
        updateScrollBottom(s);
        // Still not enough content to scroll? Keep filling until it is.
        if (s.hasMore && list.length && el.scrollHeight <= el.clientHeight + 40) loadOlder();
      })
      .catch((err) => {
        if (active !== s) return;
        s.loadingOlder = false;
        s.olderFailedAt = Date.now();
        updateOlderIndicator(s);
        toast(err.message || '加载更早消息失败', 'error');
      });
  }

  // ---------- websocket ----------
  function handleWsMessage(msg) {
    const s = active;
    if (!s || !msg) return;
    if (msg.type === '__connected') {
      subscribe();
      if (s.roleView) subscribeChild(s, s.roleView);
      return;
    }
    if (msg.type === '__disconnected') { return; }
    if (msg.session_id && msg.session_id !== s.sid) {
      if (s.roleView && s.roleView.childSessionId === msg.session_id) handleChildMessage(s, s.roleView, msg);
      return;
    }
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
      s.pendingSteers = Array.isArray(msg.steers)
        ? msg.steers.filter((t) => typeof t === 'string' && t).map((text) => ({ text }))
        : [];
      // Never clobber a queue item that is mid-send: the persisted queue may
      // still contain the entry we already shifted out locally.
      if (Array.isArray(msg.queued_after_run) && !s.sending) {
        s.queuedAfterRun = normalizeQueuedAfterRun(msg.queued_after_run);
        s.queuedDirty = false;
      }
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
      loadRoles();
      loadConfig().then(() => {
        if (active !== s) return;
        renderComposer();
        renderInspector();
        renderTopbar();
        // A queued "send after run" item restored from disk should still go
        // out when the run it was waiting for is already over.
        if (!s.running && s.queuedAfterRun.length) maybeSendQueuedAfterRun(s);
      });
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
      const isReplay = msg.seq <= s.lastSeq;
      if (isReplay) {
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
      processEvent(msg.event, isReplay);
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

  function processEvent(ev, isReplay) {
    const s = active;
    if (!s || !ev) return;
    switch (ev.type) {
      case 'run_start':
        s.runGen++;
        s.running = true;
        s.aborting = false;
        s.waitingApproval = false;
        s.pendingApproval = null;
        s.approvalChimed = new Set();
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
      case 'tool_start': {
        // policy_decision may have created the card first; reuse it so the
        // same call never shows a finished row plus a stale running row.
        const t = findTool(ev.call_id);
        if (t) {
          t.name = ev.name || t.name;
          if (ev.input != null) t.input = ev.input;
          if (ev.timeout_ms != null) t.timeout_ms = ev.timeout_ms;
          if (t.status === 'running' || t.status === 'waiting') t.status = 'running';
        } else {
          addTool({ call_id: ev.call_id, name: ev.name, input: ev.input, status: 'running', timeout_ms: ev.timeout_ms });
        }
        scheduleStreamRender();
        break;
      }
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
          const wasWaitingSame = s.pendingApproval && s.pendingApproval.call_id === ev.call_id;
          s.pendingApproval = { call_id: ev.call_id, name: t.name, input: t.input, reason: t.reason, rule: t.rule, timeout_ms: ev.timeout_ms };
          s.waitingApproval = true;
          // A call that needs a human must always chime, even if the tab is
          // focused; dedupe repeated ask events for the same call.
          if (!wasWaitingSame && !s.approvalChimed.has(ev.call_id)) {
            s.approvalChimed.add(ev.call_id);
            if (E.chimes) E.chimes.play('approval');
            if (document.hidden && E.app && E.app.markTitle) E.app.markTitle('● 需要审批 · EMA');
          }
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
      case 'role_start': {
        s.stream.items.push({ kind: 'role', run_id: ev.run_id, child_session_id: ev.child_session_id || '', role: ev.role, task: ev.task || '', status: 'running', turns: 0 });
        upsertRole(s, {
          run_id: ev.run_id, child_session_id: ev.child_session_id || '', role: ev.role || '',
          task: ev.task || '', status: 'running', turns: 0, tokens: 0, created_at: Date.now(),
        });
        renderTopbar();
        renderInspector();
        if (s.roleOverlay) renderRoleWindow();
        scheduleStreamRender();
        break;
      }
      case 'role_update': {
        const r = s.stream.items.find((i) => i.kind === 'role' && i.run_id === ev.run_id);
        if (r) { r.status = ev.status || r.status; r.turns = ev.turns || r.turns; r.tokens = ev.tokens || r.tokens; }
        const row = s.roles.find((x) => x.run_id === ev.run_id);
        if (row) {
          row.status = ev.status || row.status;
          if (ev.turns != null) row.turns = ev.turns;
          if (ev.tokens != null) row.tokens = ev.tokens;
        }
        renderTopbar();
        renderInspector();
        if (s.roleOverlay) renderRoleWindow();
        scheduleStreamRender();
        break;
      }
      case 'role_end': {
        const r = s.stream.items.find((i) => i.kind === 'role' && i.run_id === ev.run_id);
        if (r) { r.status = ev.status || 'settled'; r.report = ev.report || ''; }
        const row = s.roles.find((x) => x.run_id === ev.run_id);
        if (row) {
          row.status = ev.status || 'settled';
          if (ev.report != null) row.report = ev.report;
          row.detailLoaded = true;
          row.ended_at = row.ended_at || Date.now();
        }
        renderTopbar();
        renderInspector();
        if (s.roleOverlay) renderRoleWindow();
        scheduleStreamRender();
        break;
      }
      case 'compaction':
        s.stream.items.push({ kind: 'trace', icon: 'layers', text: `上下文已压缩 · ${fmtTokens(ev.tokens_before || 0)} → ${fmtTokens(ev.tokens_after || 0)} tokens` });
        scheduleStreamRender();
        break;
      case 'steer_applied':
        // Snapshot already carries applied steers as messages and the
        // remaining server queue; replaying the event would duplicate the
        // bubble and could drop a still-pending entry.
        if (!isReplay) applySteerApplied(ev);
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
    // A call id is unique within a run: merge into the existing card instead
    // of pushing a duplicate that tool_end can never reach.
    const existing = t && t.call_id ? findTool(t.call_id) : null;
    if (existing) {
      Object.assign(existing, t);
      scheduleStreamRender();
      return existing;
    }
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
    const notifyOnFinish = !(s.config && s.config.config && s.config.config.web && s.config.config.web.notify_on_finish === false);
    if (notifyOnFinish && E.chimes) E.chimes.play('done');
    if (document.hidden) {
      if (E.app && E.app.markTitle) E.app.markTitle('● 已完成 · EMA');
      else document.title = '● 已完成 · EMA';
    }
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
      loadRoles();
      if (s.roleView) refreshChildView(s, s.roleView);
      maybeSendQueuedAfterRun(s);
    } catch (err) {
      if (active !== s) return;
      s.stream.items.push({ kind: 'trace', icon: 'alert', text: '刷新消息失败：' + (err.message || '未知错误') });
      scheduleStreamRender();
      maybeSendQueuedAfterRun(s);
    }
  }

  function scrollToBottom(force) {
    const s = active;
    if (!s || !s.scroll) return;
    if (!force && !s.follow) return;
    s.scroll.scrollTop = s.scroll.scrollHeight;
    updateScrollBottom(s);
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
        <button class="icon-btn role-tb-btn ${s.roleOverlay ? 'is-active' : ''}" data-tb="roles" title="子代理" aria-label="子代理${s.roles.length ? `（${s.roles.length} 个）` : ''}" aria-pressed="${s.roleOverlay ? 'true' : 'false'}">${icon('agent', 18)}${s.roles.length ? `<span class="role-tb-count">${esc(s.roles.length > 99 ? '99+' : String(s.roles.length))}</span>` : ''}</button>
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
    bind('roles', () => { if (s.roleOverlay) closeRoleWindow(); else openRolePanel(s.rolePanel || null); });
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
      updateScrollBottom(s);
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
    if (s.hasMore || s.loadingOlder) {
      html += `<div class="load-more-wrap" data-older-sentinel>${olderSentinelInner(s)}</div>`;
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
    requestAnimationFrame(() => {
      if (active !== s) return;
      updateScrollBottom(s);
      maybeAutoLoadOlder(s);
    });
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
          <div class="msg-user-meta">${time}${isLast && !ctx.running && !ctx.noEdit ? `<button data-edit-msg="${esc(m.id || '')}" title="编辑并重新发送这条消息">${icon('edit', 12)} 编辑重试</button>` : ''}</div>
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
        html += toolCardHtml(tool, false, ctx.keyPrefix, ctx.owner);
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

  function streamHtml(opts) {
    const s = active;
    if (!opts && !s) return '';
    const items = opts ? opts.items : s.stream.items;
    const running = opts ? !!opts.running : !!(s && s.running);
    const owner = opts ? opts.owner : s;
    const keyPrefix = opts ? (opts.keyPrefix || '') : '';
    let html = '';
    for (const it of items) {
      if (it.kind === 'text') {
        if (!(it.text || '').trim()) continue;
        html += `<div class="msg msg-assistant"><div class="msg-avatar">${brandMark()}</div><div class="msg-assistant-body"><div class="md">${renderMarkdown(it.text)}</div></div></div>`;
      } else if (it.kind === 'thinking') {
        if (!(it.text || '').trim()) continue;
        html += `<div class="msg msg-assistant"><div class="msg-avatar" style="visibility:hidden">${brandMark()}</div><div class="msg-assistant-body"><details class="thinking"><summary>${icon('chevronRight', 13)} ${running ? '正在思考' : '思考过程'}<span class="think-note">${it.text.length} 字</span></summary><div class="thinking-body">${esc(it.text)}</div></details></div></div>`;
      } else if (it.kind === 'tool') {
        html += `<div class="msg msg-assistant"><div class="msg-avatar" style="visibility:hidden">${brandMark()}</div><div class="msg-assistant-body">${toolCardHtml(it, true, keyPrefix, owner)}</div></div>`;
      } else if (it.kind === 'role') {
        html += `<div class="msg msg-assistant"><div class="msg-avatar" style="visibility:hidden">${brandMark()}</div><div class="msg-assistant-body">${roleCardHtml(it)}</div></div>`;
      } else if (it.kind === 'trace') {
        html += `<div class="trace-note"><span>${icon(it.icon || 'info', 13)} ${esc(it.text)}</span></div>`;
      }
    }
    if (running) {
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

  // A tool output is rendered as an image only when the entire trimmed output
  // is one complete base64 image data URL. Anything else stays as text.
  function parseImageDataUrl(text) {
    if (typeof text !== 'string') return null;
    const raw = text.trim();
    if (!raw.startsWith('data:')) return null;
    const marker = ';base64,';
    const idx = raw.indexOf(marker);
    if (idx < 0) return null;
    const mime = raw.slice(5, idx);
    if (!/^image\/[A-Za-z0-9.+-]+$/.test(mime)) return null;
    const data = raw.slice(idx + marker.length);
    if (!data || !/^[A-Za-z0-9+/]+={0,2}$/.test(data)) return null;
    return { mime, data, url: `data:${mime};base64,${data}` };
  }

  function toolCardHtml(t, live, keyPrefix, owner) {
    const s = owner || active;
    const out = t.output || t.partial || '';
    const image = parseImageDataUrl(out);
    // Image outputs are shown immediately (still collapsible by clicking the
    // head); ordinary text outputs keep the compact collapsed default.
    const key = (keyPrefix || '') + (t.call_id || '');
    const open = s && (s.expandedTools.has(key) || (!!image && !s.collapsedTools.has(key)));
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
    if (out) {
      const label = t.partial && !t.output ? '实时输出' : '输出';
      if (image) {
        body += `<div class="tool-section"><div class="tool-section-label">${label}</div><div class="tool-image-wrap"><img class="tool-image" src="${esc(image.url)}" alt="工具输出的图片" loading="lazy"></div></div>`;
      } else {
        const clipped = out.length > 24000 ? out.slice(0, 24000) + '\n…（输出较长，已截断显示）' : out;
        body += `<div class="tool-section"><div class="tool-section-label">${label}</div><pre class="tool-pre is-output">${esc(clipped)}</pre></div>`;
      }
    } else if (status === 'running' && !t.partial) {
      body += `<div class="tool-section"><div class="tool-section-label">输出</div><pre class="tool-args" style="color:var(--ink-3)">等待输出…</pre></div>`;
    }
    const cls = 'tool-card' + (open ? ' is-open' : '') + (status === 'fail' ? ' is-fail' : '') + (status === 'waiting' ? ' is-waiting' : '');
    return `<div class="${cls}" data-tool="${esc(key)}">
      <button class="tool-head" data-tool-toggle="${esc(key)}" aria-expanded="${open ? 'true' : 'false'}">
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
    if (d === 'ask') {
      if (rule === 'ai_approval:deny') text = 'AI 拒绝，等待你确认';
      else if (rule === 'ai_approval:fallback') text = 'AI 审批降级，等待你确认';
      else text = '等待你批准这次调用';
    } else if (d === 'deny') text = '策略拒绝了这次调用';
    else if (rule === 'human:allow') text = '你批准了这次调用';
    else if (rule === 'ai_approval:allow') text = '审批模型已放行';
    else if (rule.startsWith('ai') || rule === 'auto' || rule === 'llm') text = '审批模型自动放行';
    else text = rule ? `策略放行（${rule}）` : '策略放行';
    const detail = t.reason ? `<br><span style="color:var(--ink-3)">${esc(t.reason)}</span>` : '';
    return `<strong>${esc(text)}</strong>${detail}`;
  }

  function roleCardHtml(r) {
    const st = roleStatusInfo(r.status);
    const running = r.status === 'running' || r.status === 'queued';
    return `<div class="role-card is-clickable ${st.cls}" data-role-run="${esc(r.run_id || '')}" role="button" tabindex="0" aria-label="查看子代理 ${esc(r.role || '子代理')}">
      <div class="role-head">${icon('agent', 14)}<span class="role-name">${esc(r.role || '子代理')}</span><span class="role-status ${st.cls}">${running ? '<span class="spinner"></span>' : ''}${esc(st.label)}</span>${r.turns ? `<span class="role-turns">${r.turns} 轮</span>` : ''}<span class="role-open">查看</span></div>
      ${r.task ? `<div class="role-task">${esc(r.task)}</div>` : ''}
      ${r.report ? `<div class="role-report">${esc(r.report)}</div>` : ''}
    </div>`;
  }

  function toggleToolCard(owner, t) {
    if (!owner) return;
    const id = t.getAttribute('data-tool-toggle');
    const card = t.closest('.tool-card');
    const wasOpen = card ? card.classList.contains('is-open') : owner.expandedTools.has(id);
    const open = !wasOpen;
    if (open) {
      owner.collapsedTools.delete(id);
      owner.expandedTools.add(id);
    } else {
      owner.expandedTools.delete(id);
      owner.collapsedTools.add(id);
    }
    if (card) {
      card.classList.toggle('is-open', open);
      t.setAttribute('aria-expanded', open ? 'true' : 'false');
    }
  }

  // ---------- sub-agent panel ----------
  const ROLE_STATUS = {
    queued: { label: '排队中', cls: 'is-queued' },
    running: { label: '运行中', cls: 'is-running' },
    settled: { label: '已完成', cls: 'is-settled' },
    failed: { label: '失败', cls: 'is-failed' },
    aborted: { label: '已中止', cls: 'is-aborted' },
    budget_exceeded: { label: '超出预算', cls: 'is-failed' },
  };
  function roleStatusInfo(status) {
    return ROLE_STATUS[status] || { label: '已完成', cls: 'is-settled' };
  }

  function normalizeRole(raw, prev) {
    const base = prev || {};
    const id = (raw && (raw.id || raw.run_id)) || base.run_id || '';
    const detailLoaded = !!(raw && raw.report != null) || !!base.detailLoaded;
    return {
      run_id: id,
      child_session_id: (raw && raw.child_session_id) || base.child_session_id || '',
      role: (raw && raw.role) || base.role || '',
      task: base.detailLoaded && base.task ? base.task : ((raw && raw.task) || base.task || ''),
      status: (raw && raw.status) || base.status || 'queued',
      turns: raw && raw.turns != null ? raw.turns : (base.turns || 0),
      tokens: raw && raw.tokens != null ? raw.tokens : (base.tokens || 0),
      report: raw && raw.report != null ? raw.report : (base.report || ''),
      error: raw && raw.error != null ? raw.error : (base.error || null),
      created_at: (raw && raw.created_at) || base.created_at || 0,
      started_at: raw && raw.started_at != null ? raw.started_at : (base.started_at || null),
      ended_at: raw && raw.ended_at != null ? raw.ended_at : (base.ended_at || null),
      detailLoaded,
      detailLoading: !!base.detailLoading,
    };
  }

  function applyRoleRows(s, rows) {
    const prev = new Map(s.roles.map((r) => [r.run_id, r]));
    const seen = new Set();
    const list = [];
    for (const raw of rows) {
      if (!raw) continue;
      const r = normalizeRole(raw, prev.get(raw.id || raw.run_id));
      if (!r.run_id || seen.has(r.run_id)) continue;
      seen.add(r.run_id);
      list.push(r);
    }
    // Keep locally-known roles the page didn't return (a fresh run whose row
    // isn't in the list yet, or a selected role older than the page limit).
    for (const old of s.roles) {
      if (old && old.run_id && !seen.has(old.run_id)) list.push(old);
    }
    list.sort((a, b) => (b.created_at || 0) - (a.created_at || 0));
    s.roles = list;
    s.rolesLoaded = true;
  }

  function upsertRole(s, patch) {
    let r = s.roles.find((x) => x.run_id === patch.run_id);
    if (!r) {
      r = {
        run_id: patch.run_id, child_session_id: '', role: '', task: '', status: 'queued',
        turns: 0, tokens: 0, report: '', error: null, created_at: Date.now(),
        started_at: null, ended_at: null, detailLoaded: false, detailLoading: false,
      };
      s.roles.unshift(r);
    }
    Object.assign(r, patch);
    return r;
  }

  async function loadRoles() {
    const s = active;
    if (!s) return;
    try {
      const rows = await api(`/roles?session_id=${encodeURIComponent(s.sid)}&limit=100`);
      if (active !== s) return;
      if (Array.isArray(rows)) applyRoleRows(s, rows);
      else s.rolesLoaded = true;
      renderTopbar();
      renderInspector();
      if (s.roleOverlay) {
        if (!s.rolePanel && s.roles.length) selectRoleRun(s, s.roles[0].run_id);
        else renderRoleWindow();
      }
      if (s.rolePanel) ensureRoleDetail(s, s.rolePanel);
      if (s.roleDeepLink) maybeOpenDeepLinkRole(s);
    } catch (_) {
      if (active === s) s.rolesLoaded = true;
    }
  }

  function maybeOpenDeepLinkRole(s) {
    if (!s || active !== s || !s.roleDeepLink || s.roleDeepLinkDone) return;
    const key = s.roleDeepLink;
    const r = s.roles.find((x) => x.child_session_id === key) || s.roles.find((x) => x.run_id === key);
    if (!r) {
      if (s.rolesLoaded) s.roleDeepLinkDone = true;
      return;
    }
    s.roleDeepLinkDone = true;
    openRolePanel(r.run_id);
  }

  function ensureRoleDetail(s, runId, force) {
    const role = s.roles.find((r) => r.run_id === runId);
    if (!role) return;
    if (role.detailLoading || (role.detailLoaded && !force)) return;
    role.detailLoading = true;
    api(`/roles/${encodeURIComponent(runId)}`).then((d) => {
      if (active !== s) return;
      const r = s.roles.find((x) => x.run_id === runId);
      if (!r) return;
      r.detailLoading = false;
      if (d && typeof d === 'object') {
        if (d.task) r.task = d.task;
        if (d.report != null) r.report = d.report;
        if (d.error != null) r.error = d.error;
        if (d.status) r.status = d.status;
        if (d.turns != null) r.turns = d.turns;
        if (d.tokens != null) r.tokens = d.tokens;
        if (d.child_session_id) r.child_session_id = d.child_session_id;
        if (d.started_at != null) r.started_at = d.started_at;
        if (d.ended_at != null) r.ended_at = d.ended_at;
      }
      r.detailLoaded = true;
      renderTopbar();
      renderInspector();
      if (s.roleOverlay) renderRoleWindow();
    }).catch(() => {
      if (active !== s) return;
      const r = s.roles.find((x) => x.run_id === runId);
      if (r) r.detailLoading = false;
    });
  }

  function createRoleView(role) {
    return {
      runId: role.run_id,
      childSessionId: role.child_session_id || '',
      tab: 'chat',
      messages: [],
      hasMore: false,
      loadingOlder: false,
      olderFailedAt: 0,
      follow: true,
      scrollBuilt: false,
      msgDirty: true,
      expandedTools: new Set(),
      collapsedTools: new Set(),
      stream: emptyStream(),
      lastSeq: 0,
      ready: false,
      running: role.status === 'running' || role.status === 'queued',
      snapshotRunning: false,
      snapshotRunId: null,
      snapshotRunStartSeq: 0,
      replayStarted: false,
      provenance: {},
      loading: true,
    };
  }

  function subscribeChild(s, view) {
    if (!s || !view || !view.childSessionId || view.childSessionId === s.sid || !ws.connected) return;
    s.childSubs.add(view.childSessionId);
    ws.subscribe(view.childSessionId, 0).catch(() => {});
  }

  function unsubscribeRoleView(s) {
    if (!s || !s.roleView) return;
    const cid = s.roleView.childSessionId;
    if (cid && cid !== s.sid && s.childSubs.has(cid)) {
      try { if (ws.connected) ws.unsubscribe(cid); } catch (_) {}
      s.childSubs.delete(cid);
    }
    s.roleView = null;
  }

  function updateRoleHash(s, role) {
    if (!s) return;
    const base = '#/chat/' + encodeURIComponent(s.sid);
    const target = role && role.child_session_id ? base + '?role=' + encodeURIComponent(role.child_session_id) : base;
    if (location.hash !== target) {
      try { history.replaceState(null, '', target); } catch (_) {}
    }
  }

  function ensureRoleWindow(s) {
    if (!s || s.roleOverlay) return;
    const overlay = document.createElement('div');
    overlay.className = 'role-overlay drawer-overlay';
    overlay.innerHTML = `
      <aside class="role-window drawer" role="dialog" aria-modal="true" aria-label="子代理">
        <div class="rw-head">
          <div class="rw-head-title">${icon('agent', 18)}<h2>子代理</h2><span class="rw-head-count" data-rw-count></span></div>
          <button type="button" class="icon-btn" data-rw="close" title="关闭" aria-label="关闭子代理面板">${icon('x', 18)}</button>
        </div>
        <div class="rw-body">
          <div class="rw-side" data-rw-side></div>
          <div class="rw-main" data-rw-main></div>
        </div>
      </aside>`;
    document.body.appendChild(overlay);
    s.roleOverlay = overlay;
    const onKey = (e) => {
      if (e.key === 'Escape' && !document.querySelector('.modal-overlay')) {
        e.preventDefault();
        closeRoleWindow();
      }
    };
    document.addEventListener('keydown', onKey);
    overlay.addEventListener('click', onRoleOverlayClick);
    overlay.addEventListener('scroll', onRoleScroll, true);
    s.roleWindowCleanup = () => {
      document.removeEventListener('keydown', onKey);
      overlay.removeEventListener('click', onRoleOverlayClick);
      overlay.removeEventListener('scroll', onRoleScroll, true);
      overlay.remove();
      s.roleOverlay = null;
      s.roleWindowCleanup = null;
    };
    requestAnimationFrame(() => { if (overlay.isConnected) overlay.classList.add('is-in'); });
  }

  function onRoleOverlayClick(e) {
    const s = active;
    if (!s || !s.roleOverlay) return;
    if (e.target === s.roleOverlay) { closeRoleWindow(); return; }
    if (e.target.closest('[data-rw="close"]')) { closeRoleWindow(); return; }
    const run = e.target.closest('[data-rw-run]');
    if (run) { selectRoleRun(s, run.getAttribute('data-rw-run')); return; }
    const tab = e.target.closest('[data-rw-tab]');
    if (tab) { setRoleTab(s, tab.getAttribute('data-rw-tab')); return; }
    if (e.target.closest('[data-rw="scroll-bottom"]')) {
      const view = s.roleView;
      if (view) {
        view.follow = true;
        const sc = s.roleOverlay.querySelector('.rw-scroll');
        if (sc) sc.scrollTop = sc.scrollHeight;
        updateRoleScrollBottom(s);
      }
      return;
    }
    const tt = e.target.closest('[data-tool-toggle]');
    if (tt) { toggleToolCard(s.roleView || s, tt); return; }
    const copy = e.target.closest('[data-copy-code]');
    if (copy) {
      const pre = copy.closest('.md-code, .tool-section');
      const code = pre && pre.querySelector('pre code, pre');
      if (code) copyText(code.innerText || code.textContent || '').then(() => toast('已复制代码', 'success'));
    }
  }

  function openRolePanel(runId) {
    const s = active;
    if (!s) return;
    ensureRoleWindow(s);
    if (runId) {
      if (s.roles.find((r) => r.run_id === runId)) {
        selectRoleRun(s, runId);
      } else {
        s.rolePanel = runId;
        if (s.roleView && s.roleView.runId !== runId) unsubscribeRoleView(s);
        renderRoleWindow();
      }
      renderTopbar();
      return;
    }
    if (s.rolePanel && s.roles.find((r) => r.run_id === s.rolePanel)) {
      renderRoleWindow();
      renderTopbar();
      return;
    }
    if (s.roles.length) {
      selectRoleRun(s, s.roles[0].run_id);
      renderTopbar();
      return;
    }
    if (s.roleView) unsubscribeRoleView(s);
    s.rolePanel = null;
    updateRoleHash(s, null);
    renderRoleWindow();
    renderTopbar();
  }

  function selectRoleRun(s, runId) {
    const role = s.roles.find((r) => r.run_id === runId);
    if (!role) return;
    if (s.roleView && s.roleView.runId === runId) {
      s.rolePanel = runId;
      renderRoleWindow();
      return;
    }
    unsubscribeRoleView(s);
    const view = createRoleView(role);
    s.rolePanel = runId;
    s.roleView = view;
    updateRoleHash(s, role);
    subscribeChild(s, view);
    ensureRoleDetail(s, runId);
    loadChildData(s, view);
    renderRoleWindow();
  }

  function closeRoleWindow() {
    const s = active;
    if (!s) return;
    if (s.roleRaf) { try { cancelAnimationFrame(s.roleRaf); } catch (_) {} s.roleRaf = 0; }
    unsubscribeRoleView(s);
    if (s.roleWindowCleanup) s.roleWindowCleanup();
    s.rolePanel = null;
    s.roleView = null;
    updateRoleHash(s, null);
    renderTopbar();
  }

  function setRoleTab(s, tab) {
    if (!s || !s.roleView) return;
    if (tab !== 'chat' && tab !== 'report') return;
    s.roleView.tab = tab;
    if (tab === 'report' && s.rolePanel) ensureRoleDetail(s, s.rolePanel);
    renderRoleMain();
  }

  function loadChildData(s, view) {
    if (!view) return;
    const cid = view.childSessionId;
    if (!cid) { view.loading = false; view.ready = true; renderRoleWindow(); return; }
    view.loading = true;
    Promise.all([
      api(`/sessions/${encodeURIComponent(cid)}/messages?limit=51`).catch(() => null),
      api(`/sessions/${encodeURIComponent(cid)}/audit`).catch(() => null),
    ]).then(([rows, audit]) => {
      if (active !== s || s.roleView !== view) return;
      view.loading = false;
      if (rows) {
        const all = Array.isArray(rows) ? rows : (rows.messages || []);
        const more = all.length > 50;
        const list = more ? all.slice(-50) : all;
        if (!view.messages.length) {
          view.messages = list;
          view.msgDirty = true;
        }
        view.hasMore = more;
      }
      view.ready = true;
      if (audit) {
        const map = {};
        for (const p of (audit.provenance || [])) if (p.call_id) map[p.call_id] = p;
        view.provenance = map;
      }
      renderRoleWindow();
    });
  }

  function refreshChildView(s, view) {
    if (!s || !view || active !== s) return;
    const cid = view.childSessionId;
    if (cid) {
      Promise.all([
        api(`/sessions/${encodeURIComponent(cid)}/messages?limit=51`).catch(() => null),
        api(`/sessions/${encodeURIComponent(cid)}/audit`).catch(() => null),
      ]).then(([rows, audit]) => {
        if (active !== s || s.roleView !== view) return;
        if (rows) {
          const all = Array.isArray(rows) ? rows : (rows.messages || []);
          view.hasMore = all.length > 50;
          view.messages = view.hasMore ? all.slice(-50) : all;
          view.msgDirty = true;
          view.ready = true;
        }
        if (audit) {
          const map = {};
          for (const p of (audit.provenance || [])) if (p.call_id) map[p.call_id] = p;
          view.provenance = map;
        }
        view.loading = false;
        if (!view.running) view.stream = emptyStream();
        renderRoleWindow();
      });
    }
    if (view.runId) ensureRoleDetail(s, view.runId, true);
  }

  function handleChildMessage(s, view, msg) {
    if (!view || !msg) return;
    if (msg.type === 'snapshot') {
      view.ready = true;
      view.loading = false;
      view.running = !!(msg.status && (msg.status.status === 'running' || msg.status.status === 'waiting_approval'));
      view.snapshotRunning = view.running;
      view.snapshotRunId = msg.loop && msg.loop.run_id ? msg.loop.run_id : null;
      view.snapshotRunStartSeq = msg.run_start_seq || 0;
      view.replayStarted = false;
      view.lastSeq = msg.last_seq || 0;
      view.stream = emptyStream();
      if (Array.isArray(msg.messages_tail)) {
        view.messages = msg.messages_tail;
        view.hasMore = view.hasMore || msg.messages_tail.length >= 50;
        view.msgDirty = true;
      }
      renderRoleWindow();
      if (view.childSessionId) {
        api(`/sessions/${encodeURIComponent(view.childSessionId)}/audit`).then((audit) => {
          if (active !== s || s.roleView !== view || !audit) return;
          const map = {};
          for (const p of (audit.provenance || [])) if (p.call_id) map[p.call_id] = p;
          view.provenance = map;
          renderRoleWindow();
        }).catch(() => {});
      }
      return;
    }
    if (msg.type === 'resync') { refreshChildView(s, view); return; }
    if (msg.type === 'event') {
      const isReplay = msg.seq <= view.lastSeq;
      if (isReplay) {
        if (!view.snapshotRunning) return;
        const startSeq = view.snapshotRunStartSeq || 0;
        if (startSeq) {
          if (msg.seq < startSeq) return;
        } else if (!view.replayStarted) {
          const ev = msg.event || {};
          if (ev.type === 'run_start' && ev.run_id === view.snapshotRunId) view.replayStarted = true;
          else return;
        }
      } else {
        view.lastSeq = msg.seq;
      }
      processChildEvent(s, view, msg.event, isReplay);
    }
  }

  function appendChildStream(view, kind, text) {
    const items = view.stream.items;
    const last = items[items.length - 1];
    if (last && last.kind === kind) last.text = (last.text || '') + text;
    else items.push({ kind, text });
  }

  function childFindTool(view, callId) {
    return view.stream.items.find((i) => i.kind === 'tool' && i.call_id === callId) || null;
  }

  function childAddTool(view, t) {
    const existing = t && t.call_id ? childFindTool(view, t.call_id) : null;
    if (existing) { Object.assign(existing, t); return existing; }
    const item = Object.assign({ kind: 'tool', status: 'running', partial: '', output: '', duration_ms: 0 }, t);
    view.stream.items.push(item);
    return item;
  }

  function processChildEvent(s, view, ev, isReplay) {
    if (!ev) return;
    switch (ev.type) {
      case 'run_start':
        view.running = true;
        view.stream = emptyStream();
        break;
      case 'turn_start':
        view.stream.turn = ev.turn || 0;
        break;
      case 'text_delta':
        appendChildStream(view, 'text', ev.text || '');
        break;
      case 'thinking_delta':
        appendChildStream(view, 'thinking', ev.text || '');
        break;
      case 'tool_start': {
        const t = childFindTool(view, ev.call_id);
        if (t) {
          t.name = ev.name || t.name;
          if (ev.input != null) t.input = ev.input;
          if (t.status === 'running' || t.status === 'waiting') t.status = 'running';
        } else {
          childAddTool(view, { call_id: ev.call_id, name: ev.name, input: ev.input, status: 'running' });
        }
        break;
      }
      case 'tool_update': {
        const t = childFindTool(view, ev.call_id);
        if (t) t.partial = (t.partial || '') + (ev.partial || ev.chunk || '');
        break;
      }
      case 'tool_end': {
        const t = childFindTool(view, ev.call_id);
        if (t) {
          t.status = ev.ok ? 'ok' : 'fail';
          t.output = ev.output || '';
          t.duration_ms = ev.duration_ms || 0;
        }
        break;
      }
      case 'policy_decision': {
        const t = childFindTool(view, ev.call_id) || childAddTool(view, { call_id: ev.call_id, name: ev.tool || ev.name || 'tool', input: ev.input, status: ev.decision === 'deny' ? 'fail' : 'running' });
        t.decision = ev.decision;
        t.rule = ev.rule;
        t.reason = ev.detail || ev.reason || '';
        if (ev.decision === 'deny') t.status = 'fail';
        break;
      }
      case 'compaction':
        view.stream.items.push({ kind: 'trace', icon: 'layers', text: `上下文已压缩 · ${fmtTokens(ev.tokens_before || 0)} → ${fmtTokens(ev.tokens_after || 0)} tokens` });
        break;
      case 'run_end':
        view.running = false;
        view.snapshotRunning = false;
        refreshChildView(s, view);
        break;
      default:
        break;
    }
    scheduleRoleRender();
  }

  function scheduleRoleRender() {
    const s = active;
    if (!s || !s.roleOverlay) return;
    if (s.roleRaf) return;
    s.roleRaf = requestAnimationFrame(() => {
      s.roleRaf = 0;
      if (active === s && s.roleOverlay) renderRoleMain();
    });
  }

  function renderRoleWindow() {
    const s = active;
    if (!s || !s.roleOverlay) return;
    const countEl = s.roleOverlay.querySelector('[data-rw-count]');
    if (countEl) countEl.textContent = s.roles.length ? `${s.roles.length} 个` : '';
    renderRoleSide(s);
    renderRoleMain();
  }

  function renderRoleSide(s) {
    const el = s.roleOverlay && s.roleOverlay.querySelector('[data-rw-side]');
    if (!el) return;
    if (!s.roles.length) {
      el.innerHTML = `<div class="rw-side-empty">${icon('agent', 26)}<div>运行记录会出现在这里</div></div>`;
      return;
    }
    el.innerHTML = `<div class="rw-side-label">运行记录</div>` + s.roles.map((r) => {
      const st = roleStatusInfo(r.status);
      const activeCls = r.run_id === s.rolePanel ? 'is-selected' : '';
      const running = r.status === 'running' || r.status === 'queued';
      return `<button type="button" class="rw-item ${activeCls} ${st.cls}" data-rw-run="${esc(r.run_id)}" title="${esc(r.task || '')}">
        <span class="rw-item-top">
          <span class="rw-item-role">${esc(r.role || '子代理')}</span>
          <span class="role-status ${st.cls}">${running ? '<span class="spinner"></span>' : ''}${esc(st.label)}</span>
        </span>
        <span class="rw-item-task">${esc(r.task || '')}</span>
        <span class="rw-item-meta">${r.turns ? `<span>${r.turns} 轮</span>` : ''}<span>${fmtRelative(r.created_at || Date.now())}</span></span>
      </button>`;
    }).join('');
  }

  function updateRoleScrollBottom(s) {
    const view = s && s.roleView;
    if (!s || !s.roleOverlay || !view) return;
    const btn = s.roleOverlay.querySelector('[data-rw="scroll-bottom"]');
    const sc = s.roleOverlay.querySelector('.rw-scroll');
    if (!btn || !sc) return;
    const show = sc.scrollHeight - sc.scrollTop - sc.clientHeight > 120;
    btn.classList.toggle('is-visible', show);
    btn.setAttribute('aria-hidden', show ? 'false' : 'true');
  }

  function roleOlderSentinelInner(view) {
    if (view.loadingOlder) return '<span class="spinner" style="width:12px;height:12px"></span><span>正在加载更早消息…</span>';
    return '<span>向上滚动加载更早消息</span>';
  }

  function updateRoleOlderIndicator(s) {
    const view = s && s.roleView;
    if (!s || !s.roleOverlay || !view) return;
    const el = s.roleOverlay.querySelector('[data-role-older-sentinel]');
    if (el) el.innerHTML = roleOlderSentinelInner(view);
  }

  function maybeLoadOlderChild(s, view) {
    if (!s || !view || active !== s || s.roleView !== view) return;
    const sc = s.roleOverlay && s.roleOverlay.querySelector('.rw-scroll');
    if (!sc || !view.hasMore || view.loadingOlder || !view.messages.length || !view.childSessionId) return;
    if (Date.now() - (view.olderFailedAt || 0) < 1200) return;
    const nearTop = sc.scrollTop < 140;
    const notFilled = sc.scrollHeight <= sc.clientHeight + 40;
    if (nearTop || notFilled) loadOlderChild(s, view);
  }

  function loadOlderChild(s, view) {
    if (!s || !view || active !== s || s.roleView !== view) return;
    if (view.loadingOlder || !view.hasMore || !view.messages.length || !view.childSessionId) return;
    const sc = s.roleOverlay && s.roleOverlay.querySelector('.rw-scroll');
    view.loadingOlder = true;
    updateRoleOlderIndicator(s);
    const oldest = view.messages[0];
    api(`/sessions/${encodeURIComponent(view.childSessionId)}/messages?before=${encodeURIComponent(oldest.id)}&limit=50`)
      .then((rows) => {
        if (active !== s || s.roleView !== view) return;
        const list = Array.isArray(rows) ? rows : (rows.messages || []);
        const prevH = sc ? sc.scrollHeight : 0;
        const prevTop = sc ? sc.scrollTop : 0;
        view.messages = list.concat(view.messages);
        view.hasMore = list.length >= 50;
        view.loadingOlder = false;
        view.olderFailedAt = 0;
        view.follow = false;
        view.msgDirty = true;
        renderRoleMain();
        const sc2 = s.roleOverlay && s.roleOverlay.querySelector('.rw-scroll');
        if (sc2 && sc) sc2.scrollTop = prevTop + (sc2.scrollHeight - prevH);
        updateRoleScrollBottom(s);
        if (view.hasMore && list.length && sc2 && sc2.scrollHeight <= sc2.clientHeight + 40) loadOlderChild(s, view);
      })
      .catch((err) => {
        if (active !== s || s.roleView !== view) return;
        view.loadingOlder = false;
        view.olderFailedAt = Date.now();
        updateRoleOlderIndicator(s);
        toast(err.message || '加载更早消息失败', 'error');
      });
  }

  function onRoleScroll(e) {
    const s = active;
    if (!s || !s.roleView || !s.roleOverlay) return;
    const sc = s.roleOverlay.querySelector('.rw-scroll');
    if (!sc || e.target !== sc) return;
    const view = s.roleView;
    const near = sc.scrollHeight - sc.scrollTop - sc.clientHeight < 90;
    view.follow = near;
    updateRoleScrollBottom(s);
    maybeLoadOlderChild(s, view);
  }

  function renderRoleMain() {
    const s = active;
    if (!s || !s.roleOverlay) return;
    const el = s.roleOverlay.querySelector('[data-rw-main]');
    if (!el) return;

    if (!s.roles.length) {
      el.dataset.rwKey = '';
      el.innerHTML = `<div class="rw-empty">
        <div class="rw-empty-ico">${icon('agent', 30)}</div>
        <h3>还没有子代理运行</h3>
        <p>主代理调用 agent 派发子代理后，每次运行的对话、状态与最终报告都会记在这里。</p>
      </div>`;
      return;
    }
    const role = s.roles.find((r) => r.run_id === s.rolePanel) || s.roles[0];
    const view = s.roleView && s.roleView.runId === role.run_id ? s.roleView : null;
    const st = roleStatusInfo(role.status);
    const running = role.status === 'running' || role.status === 'queued';
    const live = role.status === 'running';
    const tab = view ? view.tab : 'chat';
    const metaParts = [
      role.turns ? `${role.turns} 轮` : '',
      role.tokens ? `${fmtTokens(role.tokens)} tokens` : '',
      role.created_at ? fmtRelative(role.created_at) : '',
    ].filter(Boolean);

    const infoHtml = `
      <div class="rw-info">
        <div class="rw-info-top">
          <span class="rw-info-ico">${icon('agent', 16)}</span>
          <div class="rw-info-main">
            <div class="rw-info-role"><span class="rw-info-name">${esc(role.role || '子代理')}</span><span class="role-status ${st.cls}">${running ? '<span class="spinner"></span>' : ''}${esc(st.label)}</span></div>
            <div class="rw-info-task" title="${esc(role.task || '')}">${esc(role.task || '')}</div>
          </div>
        </div>
        <div class="rw-info-meta">
          ${metaParts.map((t) => `<span>${esc(t)}</span>`).join('')}
          ${role.child_session_id ? `<span class="mono" title="${esc(role.child_session_id)}">${esc(role.child_session_id.slice(0, 12))}</span>` : ''}
        </div>
        <div class="rw-tabs" role="tablist" aria-label="子代理视图">
          <button type="button" class="rw-tab ${tab === 'chat' ? 'is-active' : ''}" data-rw-tab="chat" role="tab" aria-selected="${tab === 'chat'}">${icon('message', 14)} 对话</button>
          <button type="button" class="rw-tab ${tab === 'report' ? 'is-active' : ''}" data-rw-tab="report" role="tab" aria-selected="${tab === 'report'}">${icon('fileText', 14)} 报告${role.report ? '' : (running ? '<span class="rw-tab-note">生成中</span>' : '')}</button>
        </div>
      </div>`;

    const key = role.run_id + ':' + tab + ':' + (view ? 'v' : 'noview');
    if (el.dataset.rwKey !== key) {
      el.dataset.rwKey = key;
      if (view) view.scrollBuilt = false;
      el.innerHTML = `
        <div class="rw-info" data-rw-info></div>
        <div class="rw-scroll-area">
          <div class="rw-scroll" tabindex="-1" data-rw-scroll></div>
          <button type="button" class="scroll-bottom rw-scroll-bottom" data-rw="scroll-bottom" title="回到底部" aria-label="回到底部" aria-hidden="true">${icon('arrowDown', 15)}<span>回到底部</span></button>
        </div>`;
    }
    const infoEl = el.querySelector('[data-rw-info]');
    if (infoEl) infoEl.innerHTML = infoHtml;
    const scrollEl = el.querySelector('[data-rw-scroll]');
    if (!scrollEl) return;

    if (tab === 'report') {
      let bodyHtml = '';
      if (role.detailLoading && !role.detailLoaded) bodyHtml = `<div class="loading-block"><span class="spinner"></span>读取报告…</div>`;
      else if (role.report) bodyHtml = `<div class="rw-report">${esc(role.report)}</div>`;
      else if (role.error) bodyHtml = `<div class="rw-report is-error">${esc(role.error)}</div>`;
      else if (running) bodyHtml = `<div class="rw-waiting"><span class="spinner"></span>子代理正在运行，完成后会生成报告…</div>`;
      else bodyHtml = `<div class="rw-waiting">暂无报告</div>`;
      scrollEl.innerHTML = bodyHtml;
      updateRoleScrollBottom(s);
      return;
    }
    if (!view) {
      scrollEl.innerHTML = `<div class="loading-block"><span class="spinner"></span>正在加载子代理对话…</div>`;
      updateRoleScrollBottom(s);
      return;
    }

    const loading = view.loading && !view.messages.length && !view.stream.items.length;
    const empty = !view.messages.length && !view.stream.items.length && !live && view.ready;
    if (loading) {
      scrollEl.innerHTML = `<div class="loading-block"><span class="spinner"></span>正在加载子代理对话…</div>`;
      updateRoleScrollBottom(s);
      return;
    }
    if (empty) {
      scrollEl.innerHTML = `<div class="rw-waiting">${role.status === 'queued' ? '子代理正在排队…' : '这个子代理没有对话记录'}</div>`;
      updateRoleScrollBottom(s);
      return;
    }

    const prevH = scrollEl.scrollHeight;
    const prevTop = scrollEl.scrollTop;
    if (!view.scrollBuilt || view.msgDirty) {
      scrollEl.innerHTML = childConversationHtml(s, view, role, live);
      view.scrollBuilt = true;
      view.msgDirty = false;
    } else {
      const slot = scrollEl.querySelector('[data-role-stream-slot]');
      if (slot) slot.innerHTML = streamHtml({ items: view.stream.items || [], running: live, owner: view, keyPrefix: 'role:' + view.runId + ':' });
    }
    if (view.follow) scrollEl.scrollTop = scrollEl.scrollHeight;
    else scrollEl.scrollTop = prevTop + (scrollEl.scrollHeight - prevH);
    updateRoleScrollBottom(s);
    if (view.follow) maybeLoadOlderChild(s, view);
  }

  function childConversationHtml(s, view, role, running) {
    const resultMap = {};
    for (const m of view.messages) {
      const p = m.payload || {};
      if (p.kind === 'tool_result' && p.call_id) resultMap[p.call_id] = p;
    }
    const keyPrefix = 'role:' + view.runId + ':';
    const ctx = { resultMap, prov: view.provenance || {}, lastUserIdx: -1, running: running, keyPrefix, owner: view, noEdit: true };
    let html = '';
    if (view.hasMore || view.loadingOlder) {
      html += `<div class="load-more-wrap" data-role-older-sentinel>${roleOlderSentinelInner(view)}</div>`;
    }
    view.messages.forEach((m, idx) => {
      html += messageHtml(m, idx, ctx);
    });
    html += `<div data-role-stream-slot>${streamHtml({ items: view.stream.items || [], running, owner: view, keyPrefix })}</div>`;
    return `<div class="rw-conv">${html}</div>`;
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
      toggleToolCard(s, t);
      return;
    }
    const roleEl = e.target.closest('[data-role-run]');
    if (roleEl) {
      openRolePanel(roleEl.getAttribute('data-role-run'));
      return;
    }
    const copy = e.target.closest('[data-copy-code]');
    if (copy) {
      const pre = copy.closest('.md-code, .file-content, .tool-section');
      const code = pre && pre.querySelector('pre code, pre');
      if (code) copyText(code.innerText || code.textContent || '').then(() => toast('已复制代码', 'success'));
      return;
    }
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
    if (s.pendingSteers.length || s.queuedAfterRun.length) {
      const steerItems = s.pendingSteers.map((p, i) => `
        <div class="pending-steer">
          <span class="pending-tag">排队中</span>
          <span class="pending-text" title="${esc(p.text)}">${esc(p.text)}</span>
          <button class="icon-btn sm" data-act="remove-steer" data-index="${i}" title="移除这条补充" aria-label="移除这条补充">${icon('x', 14)}</button>
        </div>`).join('');
      const afterItems = s.queuedAfterRun.map((q, i) => `
        <div class="pending-steer pending-after">
          <span class="pending-tag">结束后发送</span>
          <span class="pending-text" title="${esc(q.text || (q.images && q.images.length ? `[${q.images.length} 张图片]` : ''))}">${esc(q.text || (q.images && q.images.length ? `[${q.images.length} 张图片]` : ''))}</span>
          <button class="icon-btn sm" data-act="remove-after" data-index="${i}" title="移除这条待发送消息" aria-label="移除这条待发送消息">${icon('x', 14)}</button>
        </div>`).join('');
      pendingHtml = `<div class="pending-list">${steerItems}${afterItems}</div>`;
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
          ${s.running ? `<button type="button" class="composer-after" data-act="send-after" title="当前这轮结束后自动发送这条消息" aria-label="结束后发送" ${s.sending || (!value.trim() && !s.images.length) ? 'disabled' : ''}>${icon('clock', 14)} 结束后发送</button>` : ''}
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
    } else if (act === 'send-after') {
      queueAfterRun();
    } else if (act === 'remove-after') {
      const idx = Number(btn.getAttribute('data-index'));
      s.queuedAfterRun.splice(idx, 1);
      persistQueuedAfterRun(s);
      renderComposer();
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
    const after = s.composerEl.querySelector('[data-act="send-after"]');
    if (after) after.disabled = s.sending || (!ta.value.trim() && !s.images.length);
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
    // clear the composer immediately; sendPrompt owns the actual send
    s.draftSaver.cancel();
    s.draft = '';
    s.draftDirty = false;
    s.lastSavedDraft = '';
    s.images = [];
    if (ta) { ta.value = ''; autoGrow(ta); }
    sendPrompt(text, images);
  }

  function queueAfterRun() {
    const s = active;
    if (!s || s.sending || !s.running) return;
    const ta = $('#composer-text', s.composerEl);
    const text = (ta ? ta.value : s.draft).trim();
    const images = s.images.slice();
    if (!text && !images.length) return;
    s.queuedAfterRun.push({ text, images });
    s.draftSaver.cancel();
    s.draft = '';
    s.draftDirty = false;
    s.lastSavedDraft = '';
    s.images = [];
    if (ta) { ta.value = ''; autoGrow(ta); }
    // The queued text left the composer: clear the persisted draft too, so a
    // refresh does not bring it back into the input box.
    api(`/sessions/${encodeURIComponent(s.sid)}/draft`, { method: 'PUT', body: { text: '' } }).catch(() => {});
    persistQueuedAfterRun(s);
    renderComposer();
    toast('已加入队列，将在当前这轮结束后发送', 'info');
  }

  function persistQueuedAfterRun(s) {
    if (!s) return;
    const rev = ++s.queuedRev;
    s.queuedDirty = true;
    const items = s.queuedAfterRun.map((q) => {
      const item = { text: q.text || '' };
      const images = (q.images || []).map((im) => ({ mime: im.mime, data: im.data }));
      if (images.length) item.images = images;
      return item;
    });
    const sid = s.sid;
    // Serialize writes so an older snapshot of the queue can never land last.
    s.queuedSave = (s.queuedSave || Promise.resolve())
      .then(() => api(`/sessions/${encodeURIComponent(sid)}/queued`, { method: 'PUT', body: { items } }))
      .then(() => { if (s.queuedRev === rev) s.queuedDirty = false; })
      .catch(() => {});
  }

  function maybeSendQueuedAfterRun(s) {
    if (!s || active !== s || s.running || s.sending) return;
    if (!s.queuedAfterRun.length) return;
    const next = s.queuedAfterRun.shift();
    persistQueuedAfterRun(s);
    renderComposer();
    sendPrompt(next.text, next.images || [], { onFail: () => {
      if (active !== s) return;
      s.queuedAfterRun.unshift(next);
      persistQueuedAfterRun(s);
      renderComposer();
    } });
  }

  function sendPrompt(text, images, opts) {
    const s = active;
    if (!s || s.sending) return;
    images = images || [];
    if (!text && !images.length) return;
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
      // The prompt is accepted: make sure the queue head is gone on disk even
      // if the earlier best-effort save did not land.
      if (s.queuedDirty) persistQueuedAfterRun(s);
      const currentTa = $('#composer-text', s.composerEl);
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
      if (opts && opts.onFail) opts.onFail(err);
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
    }).catch((err) => {
      if (active !== s) return;
      toast(err.message || '移除失败', 'error');
      // The server queue moved on (steer applied or run ended): resubscribe to
      // get an authoritative snapshot instead of leaving a stale entry.
      if (err && (err.code === 'EMA_NO_STEER' || err.code === 'EMA_NO_RUN')) subscribe();
    });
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
    ws.send({ op: 'approve', session_id: s.sid, call_id: callId, allow }).then((ack) => {
      if (active !== s) return;
      s.approvalSending = false;
      if (ack && ack.applied === false) {
        if (s.pendingApproval && s.pendingApproval.call_id === callId) {
          s.pendingApproval = null;
          s.waitingApproval = false;
        }
        const stale = findTool(callId);
        if (stale) stale.status = 'fail';
        toast('审批已超时或失效', 'info');
        renderTopbar();
        renderComposer();
        scheduleStreamRender();
        return;
      }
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
        <div class="insp-title"><span>子代理</span><span class="insp-extra">${s.roles.length ? s.roles.length + ' 个' : ''}</span></div>
        <div class="insp-card role-insp-card">
          ${s.roles.length ? s.roles.map((r) => {
            const rst = roleStatusInfo(r.status);
            const rrun = r.status === 'running' || r.status === 'queued';
            return `<button type="button" class="role-insp-row" data-insp-role="${esc(r.run_id)}" title="${esc(r.task || '')}">
              <span class="role-insp-ico">${icon('agent', 14)}</span>
              <span class="role-insp-main">
                <span class="role-insp-role">${esc(r.role || '子代理')}</span>
                <span class="role-insp-task">${esc(r.task || '')}</span>
              </span>
              <span class="role-status ${rst.cls}">${rrun ? '<span class="spinner"></span>' : ''}${esc(rst.label)}</span>
              ${icon('chevronRight', 14)}
            </button>`;
          }).join('') : '<div class="insp-empty">暂无子代理</div>'}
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
    s.inspector.querySelectorAll('[data-insp-role]').forEach((btn) => {
      btn.addEventListener('click', () => openRolePanel(btn.getAttribute('data-insp-role')));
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

  function refreshConfig() {
    const s = active;
    if (!s || !s.session) return;
    loadConfig().then(() => {
      if (active === s) { renderComposer(); renderInspector(); renderTopbar(); }
    });
  }

  window.EMA = window.EMA || {};
  E.chat = { mount, unmount, refreshConfig };
})();
