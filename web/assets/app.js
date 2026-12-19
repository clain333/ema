(() => {
  'use strict';
  const E = window.EMA = window.EMA || {};
  const { $, $$, esc, icon, api, ws, toast } = E;

  const NAV = [
    { key: 'home', href: '#/', label: '工作区', icon: 'folder' },
    { key: 'prompts', href: '#/prompts', label: '提示词', icon: 'prompt' },
    { key: 'models', href: '#/models', label: '模型', icon: 'model' },
    { key: 'skills', href: '#/skills', label: '技能', icon: 'skill' },
    { key: 'mcp', href: '#/mcp', label: 'MCP', icon: 'mcp' },
    { key: 'schedules', href: '#/schedules', label: '定时', icon: 'clock' },
    { key: 'proxies', href: '#/proxies', label: '代理', icon: 'globe' },
    { key: 'settings', href: '#/settings', label: '设置', icon: 'settings' },
  ];
  const META = {
    home: { title: '工作区', sub: '本机项目目录' },
    workspace: { title: '工作区', sub: '会话、提示词与工作区设置' },
    prompts: { title: '提示词', sub: '全局系统提示词片段' },
    models: { title: '模型', sub: '提供方、密钥与模型参数' },
    skills: { title: '技能', sub: '可复用的提示词与脚本' },
    mcp: { title: 'MCP', sub: '外部工具服务与工具权限' },
    schedules: { title: '定时', sub: '定时触发与命令事件' },
    proxies: { title: '代理', sub: '出站网络代理' },
    settings: { title: '设置', sub: '实例、模型、工具与安全' },
  };
  const BRAND_SVG = '<svg viewBox="0 0 40 40" aria-hidden="true"><path d="M8 11h24M8 20h17M8 29h24" fill="none" stroke="currentColor" stroke-width="4" stroke-linecap="round"/></svg>';
  const BRAND_DOT_SVG = '<svg viewBox="0 0 40 40" aria-hidden="true"><path d="M8 11h24M8 20h17M8 29h24" fill="none" stroke="currentColor" stroke-width="4" stroke-linecap="round"/><circle cx="31" cy="20" r="4" fill="#d9962b"/></svg>';

  const app = {
    version: '',
    booted: false,
    authed: false,
    shellReady: false,
    sessions: [],
    sideFilter: 'all',
    running: new Set(),
    route: { name: 'home', id: null, query: {} },
    routeToken: 0,
    cleanup: null,
    sidebarOpen: false,
  };

  const root = () => $('#app');

  function parseHash() {
    let raw = location.hash || '#/';
    if (!raw.startsWith('#')) raw = '#' + raw;
    let body = raw.slice(1);
    if (body.startsWith('/')) body = body.slice(1);
    const qIdx = body.indexOf('?');
    let query = {};
    if (qIdx >= 0) {
      const qs = body.slice(qIdx + 1);
      body = body.slice(0, qIdx);
      try {
        const params = new URLSearchParams(qs);
        params.forEach((v, k) => { query[k] = v; });
      } catch (e) {}
    }
    const parts = body.split('/').filter(Boolean);
    if (parts[0] === 'chat' && parts[1]) {
      return { name: 'chat', id: decodeURIComponent(parts[1]), query };
    }
    if (parts[0] === 'workspace' && parts[1]) {
      return { name: 'workspace', id: decodeURIComponent(parts[1]), query };
    }
    const known = ['prompts', 'models', 'skills', 'mcp', 'schedules', 'proxies', 'settings'];
    if (parts.length && known.includes(parts[0])) {
      return { name: parts[0], id: null, query };
    }
    return { name: 'home', id: null, query };
  }

  // ---------- login ----------
  function renderLogin(message) {
    app.authed = false;
    app.shellReady = false;
    app.booted = true;
    ws.close();
    const el = root();
    el.innerHTML = `
      <div class="login-view">
        <aside class="login-aside">
          <div class="login-brand"><span class="mark">${BRAND_DOT_SVG}</span> EMA</div>
          <div class="login-statement">
            <h1>把任务交给它，看它读代码、改文件、跑命令。</h1>
            <p>EMA 是运行在你自己机器上的编码代理。会话、文件改动与配置都留在本机，每一步工具调用都看得见，需要确认的操作会先停下来问你。</p>
          </div>
          <div class="login-aside-foot">
            <span>本地运行</span><span>${app.version ? 'v' + esc(app.version) : 'EMA'}</span>
          </div>
        </aside>
        <main class="login-main">
          <div class="login-card">
            <div class="login-brand-mobile"><span class="mark">${BRAND_SVG}</span> EMA</div>
            <h2>输入访问密码</h2>
            <p class="login-sub">这个实例开启了访问密码。输入后即可打开会话与工作区。</p>
            <form class="login-form" id="login-form" novalidate>
              <div class="login-error" id="login-error" role="alert"></div>
              <div class="password-field">
                <input class="input" id="login-password" type="password" autocomplete="current-password" placeholder="访问密码" aria-label="访问密码" autofocus>
                <button type="button" class="password-toggle" id="login-toggle" aria-label="显示密码">${icon('eye', 17)}</button>
              </div>
              <button class="btn primary block" type="submit" id="login-submit">进入 EMA</button>
            </form>
            <div class="login-foot">
              <span>密码保存在本机配置中，由服务器管理员设置。</span>
            </div>
          </div>
        </main>
      </div>`;
    const errBox = $('#login-error');
    const showErr = (msg) => {
      if (!errBox) return;
      errBox.innerHTML = `${icon('alert', 15)}<span>${esc(msg)}</span>`;
      errBox.classList.add('is-visible');
    };
    if (message) showErr(message);
    const input = $('#login-password');
    const toggle = $('#login-toggle');
    if (toggle) toggle.addEventListener('click', () => {
      const isPw = input.type === 'password';
      input.type = isPw ? 'text' : 'password';
      toggle.innerHTML = icon(isPw ? 'eyeOff' : 'eye', 17);
      toggle.setAttribute('aria-label', isPw ? '隐藏密码' : '显示密码');
      input.focus();
    });
    const form = $('#login-form');
    const btn = $('#login-submit');
    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      const pw = input.value;
      if (!pw) { showErr('请输入访问密码。'); input.focus(); return; }
      errBox.classList.remove('is-visible');
      btn.disabled = true;
      btn.textContent = '正在验证…';
      try {
        await api('/auth/login', { method: 'POST', body: { password: pw } });
        app.authed = true;
        initShell();
      } catch (err) {
        let msg;
        if (err.code === 'EMA_IP_BLOCKED') msg = '当前 IP 已被暂时禁止登录。请稍等一段时间再试，或从服务器的限制名单中解除。';
        else if (err.code === 'EMA_AUTH_FAILED' && err.data && err.data.reason === 'throttled') msg = '密码错误次数过多，请稍等片刻再试。';
        else if (err.code === 'EMA_AUTH_FAILED') msg = '密码不正确，请重新输入。';
        else if (err.code === 'EMA_NETWORK') msg = err.message;
        else msg = err.message || '登录失败，请重试。';
        showErr(msg);
        input.select();
      } finally {
        btn.disabled = false;
        btn.textContent = '进入 EMA';
      }
    });
    setTimeout(() => input.focus(), 30);
  }

  // ---------- shell ----------
  function shellHtml() {
    return `
      <div class="app-shell" id="shell">
        <aside class="sidebar" id="sidebar" aria-label="主导航">
          <div class="side-brand">
            <span class="brand-mark">${BRAND_SVG}</span>
            <span class="brand-text"><span class="brand-name">EMA</span><span class="brand-sub">编码代理工作台</span></span>
            <button class="side-close" type="button" data-close-sidebar aria-label="关闭导航">${icon('x', 18)}</button>
          </div>
          <div class="side-top">
            <button class="new-session-btn" type="button" data-new-session>${icon('plus', 16)} 新建会话</button>
          </div>
          <div class="side-sessions">
            <div class="side-sessions-head">
              <span class="side-label">会话</span>
              <select class="side-filter" id="side-filter" aria-label="筛选会话">
                <option value="all">全部</option>
                <option value="pinned">置顶</option>
                <option value="archived">已归档</option>
                <option value="running">运行中</option>
              </select>
            </div>
            <div class="session-list" id="session-list"></div>
          </div>
          <nav class="side-nav" aria-label="功能导航">
            ${NAV.map((n) => `<a class="nav-item" href="${n.href}" data-nav="${n.key}">${icon(n.icon, 16)}<span>${esc(n.label)}</span></a>`).join('')}
          </nav>
          <div class="side-foot">
            <span class="conn-dot is-wait" id="conn-dot"></span>
            <span id="conn-text">正在连接</span>
            <span class="ver" id="ver-text">${app.version ? 'v' + esc(app.version) : ''}</span>
          </div>
        </aside>
        <div class="sidebar-scrim" data-close-sidebar></div>
        <div class="main-area">
          <header class="topbar" id="topbar"></header>
          <div class="view-body" id="view-body"></div>
        </div>
      </div>`;
  }

  function initShell() {
    if (app.shellReady) return;
    app.shellReady = true;
    app.authed = true;
    app.booted = true;
    const el = root();
    el.innerHTML = shellHtml();
    bindShell();
    updateConn('connecting');
    ws.onStatus((status) => {
      if (!app.shellReady) return;
      if (status === 'connected') updateConn('connected');
      else if (status === 'reconnecting') updateConn('reconnecting');
    });
    ws.onMessage(handleGlobalWs);
    ws.connect();
    refreshSessions();
    renderRoute();
  }

  function bindShell() {
    $('#side-filter').addEventListener('change', (e) => {
      app.sideFilter = e.target.value;
      renderSidebarSessions();
    });
    $('#shell').addEventListener('click', (e) => {
      if (e.target.closest('[data-close-sidebar]')) setSidebarOpen(false);
      // Page views (#view-body) bind their own [data-new-session] handlers, so
      // only react to shell-level triggers here; otherwise one click would open
      // two stacked dialogs and closing the top one leaves the other behind.
      if (e.target.closest('#view-body')) return;
      if (e.target.closest('[data-new-session]')) {
        setSidebarOpen(false);
        if (E.pages && E.pages.openNewSession) E.pages.openNewSession({});
      }
      const topNew = e.target.closest('[data-top-new]');
      if (topNew) {
        if (E.pages && E.pages.openNewSession) E.pages.openNewSession({});
      }
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && app.sidebarOpen) setSidebarOpen(false);
    });
  }

  function updateConn(kind) {
    const dot = $('#conn-dot');
    const text = $('#conn-text');
    if (!dot || !text) return;
    dot.classList.remove('is-off', 'is-wait');
    if (kind === 'connected') { text.textContent = '已连接'; }
    else if (kind === 'reconnecting') { dot.classList.add('is-wait'); text.textContent = '正在重连'; }
    else if (kind === 'offline') { dot.classList.add('is-off'); text.textContent = '连接已断开'; }
    else { dot.classList.add('is-wait'); text.textContent = '正在连接'; }
  }

  function handleGlobalWs(msg) {
    if (!msg || !msg.type) return;
    if (msg.type === 'session_statuses' && Array.isArray(msg.running_sessions)) {
      app.running = new Set(msg.running_sessions);
      renderSidebarSessions();
      return;
    }
    if (msg.type === 'session_status') {
      if (msg.running) app.running.add(msg.session_id);
      else app.running.delete(msg.session_id);
      renderSidebarSessions();
    }
  }

  async function refreshSessions() {
    if (!app.shellReady) return;
    try {
      const list = await api('/sessions?all=1&limit=150');
      app.sessions = Array.isArray(list) ? list : (list && list.sessions ? list.sessions : []);
    } catch (e) {
      app.sessions = [];
    }
    if (app.shellReady) renderSidebarSessions();
  }

  function sessionTitle(s) {
    return s.title || (s.cwd ? E.basename(s.cwd) : '未命名会话') || '未命名会话';
  }

  function renderSidebarSessions() {
    const host = $('#session-list');
    if (!host) return;
    const filter = app.sideFilter;
    const isSessRunning = (s) => app.running.has(s.id) || E.app.isRunning(s.id);
    let list = app.sessions.filter((s) => s.kind !== 'role');
    if (filter === 'archived') list = list.filter((s) => s.archived);
    else if (filter === 'pinned') list = list.filter((s) => s.pinned && !s.archived);
    else if (filter === 'running') list = list.filter((s) => !s.archived && isSessRunning(s));
    else list = list.filter((s) => !s.archived);
    const byTime = (a, b) => (E.parseTime(b.updated_at || b.created_at) || 0) - (E.parseTime(a.updated_at || a.created_at) || 0);
    const pinned = list.filter((s) => s.pinned).sort(byTime);
    const rest = list.filter((s) => !s.pinned).sort(byTime);
    const activeId = app.route.name === 'chat' ? app.route.id : null;
    const row = (s) => {
      const running = isSessRunning(s);
      const t = E.parseTime(s.updated_at || s.created_at);
      const meta = [];
      if (running) meta.push('运行中');
      if (s.archived) meta.push('已归档');
      if (t) meta.push(E.fmtRelative(t));
      if (s.message_count != null && !s.archived) meta.push(`${s.message_count} 条`);
      return `<a class="session-item ${s.id === activeId ? 'is-active' : ''}" href="#/chat/${encodeURIComponent(s.id)}" title="${esc(sessionTitle(s))}">
        ${running ? '<span class="session-dot"></span>' : ''}
        <span class="session-main">
          <span class="session-title">${esc(sessionTitle(s))}</span>
          ${s.cwd ? `<span class="session-cwd" title="${esc(s.cwd)}">${icon('folder', 11)}<span>${esc(E.shortenPath(s.cwd, 30))}</span></span>` : ''}
          <span class="session-meta">${meta.map((m, i) => `${i ? '<span class="sep">·</span>' : ''}<span>${esc(m)}</span>`).join('')}</span>
        </span>
      </a>`;
    };
    let html = '';
    if (!list.length) {
      html = `<div class="session-empty">${filter === 'archived' ? '没有已归档的会话。' : filter === 'pinned' ? '还没有置顶的会话。在会话菜单里可以置顶常用会话。' : filter === 'running' ? '还没有运行中的会话。' : '还没有会话。点上面的「新建会话」，指定一个工作目录就可以开始。'}</div>`;
    } else if (filter === 'all') {
      if (pinned.length) html += `<div class="session-group-label">${icon('pin', 12)} 置顶</div>` + pinned.map(row).join('');
      if (rest.length) html += `${pinned.length ? `<div class="session-group-label">最近</div>` : ''}` + rest.map(row).join('');
    } else {
      html = list.sort(byTime).map(row).join('');
    }
    host.innerHTML = html;
  }

  function setSidebarOpen(open) {
    app.sidebarOpen = !!open;
    const shell = $('#shell');
    if (shell) shell.classList.toggle('is-sidebar-open', app.sidebarOpen);
  }

  function renderPageTopbar(name) {
    const topbar = $('#topbar');
    if (!topbar) return;
    const meta = META[name] || META.home;
    topbar.innerHTML = `
      <button class="topbar-menu" type="button" data-top-menu aria-label="打开导航">${icon('menu', 20)}</button>
      <div class="topbar-title-wrap">
        <div class="topbar-title">${esc(meta.title)}</div>
        <div class="topbar-sub">${esc(meta.sub)}</div>
      </div>
      <div class="topbar-actions">
        <button class="btn primary sm hide-xs" type="button" data-top-new>${icon('plus', 14)} 新建会话</button>
      </div>`;
    const menu = topbar.querySelector('[data-top-menu]');
    if (menu) menu.addEventListener('click', () => setSidebarOpen(true));
  }

  function closeCleanup() {
    if (app.cleanup) {
      try { app.cleanup(); } catch (e) {}
      app.cleanup = null;
    }
  }

  async function renderRoute() {
    if (!app.shellReady) return;
    const route = parseHash();
    if (route.name === 'prompts' && route.query && route.query.project) {
      history.replaceState(null, '', '#/workspace/' + encodeURIComponent(route.query.project) + '?tab=prompts');
      return renderRoute();
    }
    if (route.name === 'settings' && route.query && (route.query.tab === 'workspace' || route.query.project)) {
      const pid = route.query.project;
      history.replaceState(null, '', pid ? '#/workspace/' + encodeURIComponent(pid) + '?tab=settings' : '#/');
      return renderRoute();
    }
    app.route = route;
    const token = ++app.routeToken;
    setSidebarOpen(false);
    $$('.nav-item').forEach((a) => {
      const key = a.getAttribute('data-nav');
      const active = route.name === 'chat' ? false : (key === route.name || (route.name === 'workspace' && key === 'home'));
      a.classList.toggle('is-active', active);
      if (active) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
    });
    renderSidebarSessions();
    const view = $('#view-body');
    const topbar = $('#topbar');
    const shell = $('#shell');
    if (!view || !topbar || !shell) return;
    closeCleanup();
    shell.classList.remove('inspector-open');
    view.innerHTML = '';
    const mountEl = document.createElement('div');
    mountEl.className = 'view-mount';
    view.appendChild(mountEl);
    const titles = {
      home: '工作区', workspace: '工作区', prompts: '提示词', models: '模型', skills: '技能',
      mcp: 'MCP', schedules: '定时', proxies: '代理', settings: '设置',
    };
    if (route.name === 'chat') {
      setTitle('会话 · EMA');
      mountEl.remove();
      const target = app.sessions.find((s) => s.id === route.id);
      if (target && target.kind === 'role' && target.parent_session_id) {
        navigate('#/chat/' + encodeURIComponent(target.parent_session_id) + '?role=' + encodeURIComponent(route.id));
        return;
      }
      if (E.chat && E.chat.mount) {
        const cleanup = E.chat.mount(view, topbar, route.id, route.query || {});
        app.cleanup = typeof cleanup === 'function' ? cleanup : null;
      }
      return;
    }
    setTitle(`${titles[route.name] || '工作区'} · EMA`);
    renderPageTopbar(route.name);
    const fn = E.pages && E.pages[route.name];
    if (!fn) {
      mountEl.innerHTML = `<div class="page-scroll"><div class="page"><div class="error-block">页面不存在。<button class="btn ghost" type="button" data-go-home>返回工作区</button></div></div></div>`;
      const b = mountEl.querySelector('[data-go-home]');
      if (b) b.addEventListener('click', () => navigate('#/'));
      return;
    }
    try {
      const cleanup = await fn(mountEl, { query: route.query || {}, route });
      if (token !== app.routeToken) {
        if (typeof cleanup === 'function') { try { cleanup(); } catch (e) {} }
        return;
      }
      if (typeof cleanup === 'function') app.cleanup = cleanup;
    } catch (err) {
      if (token !== app.routeToken) return;
      mountEl.innerHTML = `<div class="page-scroll"><div class="page"><div class="error-block">${esc(err && err.message ? err.message : '页面加载失败。')}<div style="margin-top:10px"><button class="btn ghost sm" type="button" data-route-retry>重试</button></div></div></div></div>`;
      const b = mountEl.querySelector('[data-route-retry]');
      if (b) b.addEventListener('click', () => renderRoute());
    }
  }

  // Keep the unread marker (● …) until the tab is visible again, then restore
  // the title that matches the current route.
  function setTitle(title) {
    app.baseTitle = title;
    if (!document.hidden) document.title = title;
  }
  function markTitle(title) {
    if (document.hidden) document.title = title;
  }
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && app.baseTitle) document.title = app.baseTitle;
  });

  function navigate(hash) {
    if (!hash) hash = '#/';
    if (location.hash === hash) renderRoute();
    else location.hash = hash;
  }

  async function teardownShell() {
    closeCleanup();
    if (E.chat && E.chat.unmount) E.chat.unmount();
    app.shellReady = false;
    app.authed = false;
    app.cleanup = null;
    ws.close();
    updateConn('offline');
  }

  function handleUnauthorized() {
    if (!app.shellReady && !app.authed) {
      if (!app.booted) return;
      // already showing login
    }
    if (!app.shellReady) return;
    teardownShell();
    renderLogin('登录状态已失效，请重新输入访问密码。');
  }

  async function recheckAuth() {
    try {
      const s = await api('/auth/session');
      if (s && s.required && !s.authenticated) {
        if (app.shellReady) teardownShell();
        renderLogin('密码已更新，请使用新密码登录。');
        return;
      }
      if (!app.shellReady) initShell();
    } catch (err) {
      if (err && err.status === 401) handleUnauthorized();
    }
  }

  // ---------- boot ----------
  async function boot() {
    E.app = {
      navigate,
      refreshSessions,
      setSidebarOpen,
      setInspectorOpen(open) {
        const shell = $('#shell');
        if (shell) shell.classList.toggle('inspector-open', !!open);
      },
      onConfigChanged() {
        refreshSessions();
        if (E.chat && E.chat.refreshConfig) E.chat.refreshConfig();
      },
      markTitle,
      onUnauthorized: handleUnauthorized,
      recheckAuth,
      isRunning(id) { return app.running.has(id); },
    };
    E.onUnauthorized = handleUnauthorized;
    window.addEventListener('hashchange', () => { renderRoute(); });
    try {
      const health = await api('/health');
      if (health && health.version) app.version = health.version;
    } catch (e) {}
    try {
      const session = await api('/auth/session');
      if (session && session.required && !session.authenticated) {
        renderLogin('');
        return;
      }
      initShell();
    } catch (err) {
      if (err && err.status === 401) {
        renderLogin('');
      } else {
        renderLogin('无法连接 EMA 服务。请确认服务仍在运行，然后刷新页面。');
      }
    }
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();
})();
