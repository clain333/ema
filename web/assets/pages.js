/* EMA pages: workspaces, sessions, prompts, models, skills, MCP, proxies, settings. */
(function () {
  'use strict';

  const E = window.EMA;
  const { $, $$, esc, icon, api, toast, openModal, closeTopModal, confirmDialog, promptDialog,
    copyText, openMenu, fmtBytes, fmtNum, fmtTokens, fmtDuration, fmtRelative, fmtDate, fmtTimeShort,
    parseTime, basename, shortenPath } = E;

  function loadingHtml(text) {
    return `<div class="loading-block"><span class="spinner"></span>${esc(text || '正在加载…')}</div>`;
  }
  function errorHtml(err, retryLabel) {
    const msg = err && err.message ? err.message : '加载失败';
    return `<div class="error-block">${icon('alert', 18)}<div><div>${esc(msg)}</div><button class="btn ghost sm" data-retry>${esc(retryLabel || '重试')}</button></div></div>`;
  }
  function emptyHtml(iconName, title, desc, actionHtml) {
    return `<div class="empty-state"><div class="empty-icon">${icon(iconName || 'inbox', 22)}</div>
      <h3>${esc(title)}</h3>${desc ? `<p>${esc(desc)}</p>` : ''}${actionHtml || ''}</div>`;
  }
  function headHtml(title, desc, actionsHtml) {
    return `<div class="page-head"><div><h1>${esc(title)}</h1>${desc ? `<p class="page-desc">${esc(desc)}</p>` : ''}</div>${actionsHtml ? `<div class="page-head-actions">${actionsHtml}</div>` : ''}</div>`;
  }
  function sessionTitle(s) {
    const t = (s.title || '').trim();
    if (t) return t;
    return s.kind === 'role' ? '子代理会话' : '未命名会话';
  }
  function isRunning(id) {
    return !!(E.app && E.app.isRunning && E.app.isRunning(id));
  }
  function sourceTag(source) {
    if (!source || source === 'default') return '';
    const label = source === 'project' ? '工作区' : '全局';
    return `<span class="source-tag" title="该值来自${label}配置">${label}</span>`;
  }
  function sourceOf(cfg, key) {
    if (!cfg || !cfg.sources) return 'default';
    const found = cfg.sources.find((s) => s.key === key);
    return found ? found.source : 'default';
  }
  function readPath(obj, key) {
    const parts = String(key || '').split('.');
    let cur = obj;
    for (const part of parts) {
      if (cur == null) return undefined;
      cur = cur[part];
    }
    return cur;
  }
  function cfgNum(v) {
    if (v == null || v === '') return '';
    const n = Number(v);
    if (!Number.isFinite(n)) return String(v);
    return String(Math.round(n * 10000) / 10000);
  }
  function splitLines(text) {
    return String(text || '').split('\n').map((s) => s.trim()).filter(Boolean);
  }
  function parseKV(text, sep) {
    const out = {};
    String(text || '').split('\n').forEach((line) => {
      const raw = line.trim();
      if (!raw || raw.startsWith('#')) return;
      const idx = raw.indexOf(sep);
      if (idx < 0) return;
      const k = raw.slice(0, idx).trim();
      const v = raw.slice(idx + sep.length).trim();
      if (k) out[k] = v;
    });
    return out;
  }
  function kvToText(obj) {
    return Object.keys(obj || {}).map((k) => `${k}=${obj[k]}`).join('\n');
  }
  function headerToText(obj) {
    return Object.keys(obj || {}).map((k) => `${k}: ${obj[k]}`).join('\n');
  }
  function parseHeaders(text) {
    const out = {};
    String(text || '').split('\n').forEach((line) => {
      const raw = line.trim();
      if (!raw || raw.startsWith('#')) return;
      const idx = raw.indexOf(':');
      if (idx < 0) return;
      const k = raw.slice(0, idx).trim();
      const v = raw.slice(idx + 1).trim();
      if (k) out[k] = v;
    });
    return out;
  }

  // ---------- new session dialog ----------
  let newSessionModal = null;
  let newSessionPending = false;
  async function openNewSession(opts) {
    opts = opts || {};
    // Only ever keep one new-session dialog on screen; re-focus the existing
    // one instead of stacking duplicates that outlive the first submit. The
    // pending flag is set before the first await so concurrent calls (e.g. a
    // click bubbling into two handlers) are deduped as well.
    if (newSessionModal) {
      const cwdInput = newSessionModal.$('input[name="cwd"]');
      if (cwdInput) { try { cwdInput.focus(); } catch (e) {} }
      return null;
    }
    if (newSessionPending) return null;
    newSessionPending = true;
    let projects = opts.projects;
    try {
      if (!projects) {
        try { projects = await api('/projects'); } catch (e) { projects = []; }
      }
    } finally {
      newSessionPending = false;
    }
    if (newSessionModal) return null;
    const roots = (projects || []).map((p) => (p.project ? p.project.root : p.root)).filter(Boolean);
    const defaultCwd = opts.cwd || localStorage.getItem('ema.lastCwd') || roots[0] || '';
    let modal;
    modal = openModal({
      label: '新建会话',
      size: 'sm',
      dismissable: false,
      html: `<form class="modal-form" id="new-session-form">
        <div class="modal-head"><h2 class="modal-title">新建会话</h2><p class="modal-desc">会话在指定目录中运行，该目录会成为一个工作区。</p></div>
        <div class="modal-body">
          <label class="field"><span class="field-label">工作目录</span>
            <input class="input mono" name="cwd" list="ns-cwd-list" value="${esc(defaultCwd)}" placeholder="/path/to/project" autocomplete="off" required>
            <datalist id="ns-cwd-list">${roots.map((r) => `<option value="${esc(r)}"></option>`).join('')}</datalist>
            <span class="field-hint">目录必须已存在；新目录会出现在工作区列表里。</span>
          </label>
          ${roots.length ? `<div class="field"><span class="field-label">使用已有工作区</span><div class="catalog-list">${roots.slice(0, 8).map((r) => `<button type="button" class="catalog-chip" data-use-cwd="${esc(r)}">${esc(basename(r) || r)}</button>`).join('')}</div></div>` : ''}
          <label class="field"><span class="field-label">标题（可选）</span>
            <input class="input" name="title" placeholder="留空会自动使用第一条消息" autocomplete="off">
          </label>
          <div class="login-error" id="ns-error" role="alert"></div>
        </div>
        <div class="modal-foot">
          <button type="button" class="btn ghost" data-act="cancel">取消</button>
          <button type="submit" class="btn primary">创建会话</button>
        </div>
      </form>`,
      onMount(m) {
        const form = m.$('#new-session-form');
        const errEl = m.$('#ns-error');
        m.$('[data-act="cancel"]').addEventListener('click', () => m.close());
        m.$$('[data-use-cwd]').forEach((b) => b.addEventListener('click', () => {
          form.cwd.value = b.getAttribute('data-use-cwd');
          form.cwd.focus();
        }));
        form.addEventListener('submit', async (e) => {
          e.preventDefault();
          const cwd = form.cwd.value.trim();
          const title = form.title.value.trim();
          if (!cwd) { form.cwd.focus(); return; }
          errEl.classList.remove('is-visible');
          m.setBusy(true);
          try {
            const created = await api('/sessions', { method: 'POST', body: { cwd, title: title || undefined } });
            localStorage.setItem('ema.lastCwd', cwd);
            m.close();
            if (E.app && E.app.refreshSessions) E.app.refreshSessions();
            if (E.app && E.app.navigate) E.app.navigate('#/chat/' + created.id);
          } catch (err) {
            errEl.textContent = err.code === 'EMA_BAD_CWD' ? '无法使用这个目录：请确认路径存在并且是文件夹。' : (err.message || '创建会话失败');
            errEl.classList.add('is-visible');
          } finally {
            m.setBusy(false);
          }
        });
      },
      onClose() { if (newSessionModal === modal) newSessionModal = null; },
    });
    newSessionModal = modal;
    return modal;
  }

  // Create a session directly inside an existing workspace (no dialog): used
  // by the workspace page's "在此新建会话" buttons, which already know the
  // project id and root. A single-flight flag prevents double clicks from
  // creating duplicate sessions.
  let quickCreatePending = false;
  async function createSessionInWorkspace(project) {
    if (!project || !project.id || !project.root) return null;
    if (quickCreatePending) return null;
    quickCreatePending = true;
    try {
      const created = await api('/sessions', { method: 'POST', body: { project_id: project.id, cwd: project.root } });
      localStorage.setItem('ema.lastCwd', project.root);
      if (E.app && E.app.refreshSessions) E.app.refreshSessions();
      if (E.app && E.app.navigate) E.app.navigate('#/chat/' + created.id);
      return created;
    } catch (err) {
      toast(err && err.code === 'EMA_BAD_CWD' ? '无法使用这个目录：请确认路径存在并且是文件夹。' : ((err && err.message) || '创建会话失败'), 'error');
      return null;
    } finally {
      quickCreatePending = false;
    }
  }

  // ---------- new workspace ----------
  function openNewWorkspace(opts) {
    opts = opts || {};
    let modal;
    let listing = null;
    let currentPath = '';
    let submitting = false;
    const errorText = (err) => {
      if (!err) return '操作失败。';
      if (err.code === 'EMA_BAD_CWD') return '无法使用这个目录：请确认路径存在并且是文件夹。';
      if (err.code === 'EMA_NOT_DIR') return '这个路径不是文件夹。';
      if (err.code === 'EMA_FS_DENIED') return '没有权限访问这个目录。';
      if (err.code === 'EMA_FS_EXISTS') return '这里已经有同名的文件或文件夹。';
      if (err.code === 'EMA_BAD_NAME') return '文件夹名称只能是一个名字，不能包含斜杠。';
      if (err.code === 'EMA_FS_WRITE') return '无法在这里创建文件夹。';
      return err.message || '操作失败。';
    };
    modal = openModal({
      label: '新建工作区',
      size: 'md',
      dismissable: false,
      html: `<form class="modal-form" id="new-workspace-form">
        <div class="modal-head"><h2 class="modal-title">新建工作区</h2><p class="modal-desc">选择一个本机目录作为工作区根。会话、提示词与权限都围绕它组织。</p></div>
        <div class="modal-body dir-picker-body">
          <div class="dir-nav">
            <button type="button" class="icon-btn sm" data-dir-up title="上一级" aria-label="上一级">${icon('arrowUp', 16)}</button>
            <button type="button" class="icon-btn sm" data-dir-home title="主目录" aria-label="主目录">${icon('home', 16)}</button>
            <input class="input mono dir-path-input" id="dir-path" value="" placeholder="/path/to/folder" autocomplete="off" spellcheck="false" aria-label="当前目录">
            <button type="button" class="btn ghost sm" data-dir-go>前往</button>
          </div>
          <div class="dir-mkdir" id="dir-mkdir" hidden>
            <input class="input" id="dir-mkdir-name" placeholder="新文件夹名称" autocomplete="off">
            <button type="button" class="btn primary sm" data-dir-mkdir-create>创建文件夹</button>
            <button type="button" class="btn ghost sm" data-dir-mkdir-cancel>取消</button>
          </div>
          <div class="login-error" id="nw-error" role="alert"></div>
          <div class="dir-list" id="dir-list">${loadingHtml('正在读取目录…')}</div>
        </div>
        <div class="modal-foot">
          <button type="button" class="btn ghost sm foot-left" data-dir-mkdir>${icon('plus', 14)} 新建文件夹</button>
          <button type="button" class="btn ghost" data-act="cancel">取消</button>
          <button type="submit" class="btn primary">使用此目录</button>
        </div>
      </form>`,
      onMount(m) {
        const form = m.$('#new-workspace-form');
        const pathInput = m.$('#dir-path');
        const listEl = m.$('#dir-list');
        const mkdirRow = m.$('#dir-mkdir');
        const mkdirName = m.$('#dir-mkdir-name');

        function setError(id, msg) {
          const box = m.$('#' + id);
          if (!box) return;
          if (!msg) { box.classList.remove('is-visible'); box.textContent = ''; return; }
          box.textContent = msg;
          box.classList.add('is-visible');
        }
        function setMkdir(open) {
          mkdirRow.hidden = !open;
          if (open) { mkdirName.value = ''; setTimeout(() => mkdirName.focus(), 0); }
        }
        function renderList() {
          if (!listing) return;
          const entries = listing.entries || [];
          if (!entries.length) {
            listEl.innerHTML = `<div class="dir-empty">${icon('folder', 20)}<span>这个文件夹里没有子文件夹。</span><button type="button" class="btn ghost sm" data-dir-mkdir>${icon('plus', 14)} 新建文件夹</button></div>`;
            return;
          }
          listEl.innerHTML = entries.map((e) => `<button type="button" class="dir-row" data-dir-open="${esc(e.path)}">
              <span class="dir-row-icon">${icon('folder', 16)}</span>
              <span class="dir-row-name">${esc(e.name)}</span>
              ${icon('chevronRight', 15)}
            </button>`).join('') + (listing.truncated ? '<div class="dir-truncated">只显示前 2000 个文件夹，可直接输入路径前往。</div>' : '');
        }
        async function loadDir(path, fallback) {
          setError('nw-error', '');
          listEl.innerHTML = loadingHtml('正在读取目录…');
          let res;
          try {
            res = await api('/fs/dirs' + (path ? '?path=' + encodeURIComponent(path) : ''));
          } catch (err) {
            if (!modal.overlay.isConnected) return;
            if (fallback) { loadDir('', false); return; }
            const msg = errorText(err);
            listEl.innerHTML = `<div class="error-block">${icon('alert', 16)}<div><div>${esc(msg)}</div>${listing ? '<button type="button" class="btn ghost sm" data-dir-reload>返回当前目录</button>' : ''}</div></div>`;
            const b = listEl.querySelector('[data-dir-reload]');
            if (b && listing) b.addEventListener('click', () => { pathInput.value = listing.path; renderList(); });
            return;
          }
          if (!modal.overlay.isConnected) return;
          listing = res;
          currentPath = res.path;
          pathInput.value = res.path;
          const upBtn = m.$('[data-dir-up]');
          if (upBtn) upBtn.disabled = !res.parent;
          renderList();
        }
        async function createFolder() {
          const name = mkdirName.value.trim();
          if (!name) { mkdirName.focus(); return; }
          setError('nw-error', '');
          try {
            const res = await api('/fs/mkdir', { method: 'POST', body: { parent: listing ? listing.path : '', name } });
            setMkdir(false);
            toast('文件夹已创建', 'success');
            await loadDir(res && res.path ? res.path : name);
          } catch (err) {
            setError('nw-error', errorText(err));
          }
        }
        function go() {
          const val = pathInput.value.trim();
          loadDir(val);
        }

        m.$('[data-dir-up]').addEventListener('click', () => { if (listing && listing.parent) loadDir(listing.parent); });
        m.$('[data-dir-home]').addEventListener('click', () => { if (listing && listing.home) loadDir(listing.home); else loadDir(''); });
        m.$('[data-dir-go]').addEventListener('click', go);
        m.$('[data-act="cancel"]').addEventListener('click', () => m.close());
        m.$$('[data-dir-mkdir]').forEach((btn) => btn.addEventListener('click', () => setMkdir(true)));
        m.$('[data-dir-mkdir-cancel]').addEventListener('click', () => setMkdir(false));
        m.$('[data-dir-mkdir-create]').addEventListener('click', createFolder);
        mkdirName.addEventListener('keydown', (e) => {
          if (e.key === 'Enter') { e.preventDefault(); createFolder(); }
          if (e.key === 'Escape') { e.preventDefault(); setMkdir(false); }
        });
        pathInput.addEventListener('keydown', (e) => {
          if (e.key === 'Enter') { e.preventDefault(); go(); }
        });
        listEl.addEventListener('click', (e) => {
          const open = e.target.closest('[data-dir-open]');
          if (open) { loadDir(open.getAttribute('data-dir-open')); return; }
          if (e.target.closest('[data-dir-mkdir]')) { setMkdir(true); return; }
        });
        form.addEventListener('submit', async (e) => {
          e.preventDefault();
          if (submitting) return;
          const root = (pathInput.value.trim() || currentPath || '').trim();
          if (!root) { setError('nw-error', '请选择一个目录。'); return; }
          setError('nw-error', '');
          submitting = true;
          m.setBusy(true);
          try {
            const res = await api('/projects', { method: 'POST', body: { root } });
            const project = res && res.project ? res.project : res;
            localStorage.setItem('ema.lastCwd', (project && project.root) || root);
            m.close();
            toast('工作区已创建', 'success');
            if (E.app && E.app.refreshSessions) E.app.refreshSessions();
            if (project && project.id && E.app && E.app.navigate) E.app.navigate('#/workspace/' + encodeURIComponent(project.id));
            else if (opts.onCreated) opts.onCreated(project);
          } catch (err) {
            if (modal.overlay.isConnected) {
              setError('nw-error', errorText(err));
              m.setBusy(false);
            }
          } finally {
            submitting = false;
          }
        });
        loadDir(opts.root || localStorage.getItem('ema.lastCwd') || '', true);
      },
    });
    return modal;
  }

  // ---------- workspaces ----------
  function openWorkspaceMenu(anchor, p, opts) {
    const root = p.root;
    const pid = p.id;
    const refresh = (opts && opts.onChanged) || (() => {});
    openMenu(anchor, [
      { label: '在此新建会话', icon: 'plus', onClick: () => openNewSession({ cwd: root }) },
      { label: '工作区提示词', icon: 'fileText', onClick: () => { if (E.app && E.app.navigate) E.app.navigate('#/workspace/' + encodeURIComponent(pid) + '?tab=prompts'); } },
      { label: '工作区设置', icon: 'shield', onClick: () => { if (E.app && E.app.navigate) E.app.navigate('#/workspace/' + encodeURIComponent(pid) + '?tab=settings'); } },
      { sep: true },
      { label: '清空会话记录', icon: 'trash', danger: true, onClick: async () => {
        const ok = await confirmDialog({ title: '清空这个工作区的会话？', message: `“${basename(root) || root}”中的全部会话记录将被删除。`, detail: '磁盘上的项目文件不会受影响。', confirmLabel: '清空会话', danger: true });
        if (!ok) return;
        try {
          const res = await api(`/projects/${encodeURIComponent(pid)}/sessions`, { method: 'DELETE' });
          const n = res && res.deleted != null ? res.deleted : null;
          toast(n == null ? '会话已清空' : `已删除 ${n} 个会话`, 'success');
          if (E.app && E.app.refreshSessions) E.app.refreshSessions();
          refresh();
        } catch (err) { toast(err.message || '清空失败', 'error'); }
      } },
      { label: '移除工作区', icon: 'trash', danger: true, onClick: async () => {
        const ok = await confirmDialog({ title: '移除这个工作区？', message: '工作区记录及其中的会话会被删除。', detail: `目录 ${root} 和其中的文件保留不动。`, confirmLabel: '移除工作区', danger: true });
        if (!ok) return;
        try {
          await api(`/projects/${encodeURIComponent(pid)}`, { method: 'DELETE' });
          toast('工作区已移除', 'success');
          if (E.app && E.app.refreshSessions) E.app.refreshSessions();
          if (opts && opts.onRemoved) opts.onRemoved(); else refresh();
        } catch (err) { toast(err.message || '移除失败', 'error'); }
      } },
    ], { align: 'right' });
  }

  async function mountHome(el, ctx) {
    let disposed = false;
    let projectList = [];
    el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载工作区…')}</div></div>`;
    const navigate = (hash) => { if (E.app && E.app.navigate) E.app.navigate(hash); };

    async function load() {
      let sessions = [], projects = [];
      try {
        const res = await Promise.all([
          api('/sessions?all=1&limit=300'),
          api('/projects'),
        ]);
        sessions = (Array.isArray(res[0]) ? res[0] : []).filter((s) => s.kind !== 'role');
        projects = Array.isArray(res[1]) ? res[1] : [];
      } catch (err) {
        if (disposed) return;
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(err)}</div></div>`;
        const b = el.querySelector('[data-retry]');
        if (b) b.addEventListener('click', () => { el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载工作区…')}</div></div>`; load(); });
        return;
      }
      if (disposed) return;
      projectList = projects.map((entry) => entry.project || entry);
      const stats = new Map();
      for (const s of sessions) {
        if (!s.project_id) continue;
        const st = stats.get(s.project_id) || { total: 0, last: 0, running: 0 };
        st.total += 1;
        st.last = Math.max(st.last, parseTime(s.updated_at) || 0);
        if (isRunning(s.id)) st.running += 1;
        stats.set(s.project_id, st);
      }
      const workspaces = projects.map((entry) => {
        const p = entry.project || entry;
        const st = stats.get(p.id) || { total: 0, last: 0, running: 0 };
        return {
          p,
          files: entry.file_count,
          active: st.total,
          last: st.last,
          running: st.running,
          lastTs: st.last || parseTime(p.created_at) || 0,
        };
      }).sort((a, b) => b.lastTs - a.lastTs);
      const runningCount = sessions.filter((s) => isRunning(s.id)).length;
      const workspaceRows = workspaces.map((ws) => {
        const p = ws.p;
        const meta = [
          `<span>${fmtNum(ws.active)} 个会话</span>`,
          `<span>${ws.files == null ? '—' : fmtNum(ws.files) + ' 个文件'}</span>`,
        ];
        if (ws.last) meta.push(`<span>最近活跃 ${esc(fmtRelative(ws.last))}</span>`);
        return `<div class="row-item is-clickable has-wide-actions" tabindex="0" role="link" data-open-workspace="${esc(p.id)}">
          <div class="row-icon">${icon('folder', 17)}</div>
          <div class="row-main">
            <div class="row-title">${esc(basename(p.root) || p.root)}
              ${ws.running ? `<span class="badge brass">${fmtNum(ws.running)} 个运行中</span>` : ''}
            </div>
            <div class="row-sub mono">${esc(p.root)}</div>
            <div class="ws-meta-row">${meta.join('<span class="dot"></span>')}</div>
          </div>
          <div class="row-actions">
            <button class="btn ghost sm" type="button" data-new-in="${esc(p.root)}">${icon('plus', 14)} 新建会话</button>
            <button class="icon-btn sm" type="button" data-project-menu="${esc(p.id)}" aria-label="工作区操作">${icon('more', 16)}</button>
            <span class="row-chevron" aria-hidden="true">${icon('chevronRight', 16)}</span>
          </div>
        </div>`;
      }).join('');

      el.innerHTML = `<div class="page-scroll"><div class="page">
        ${headHtml('工作区', '每个工作区以本机目录为根。进入工作区，查看它的会话、提示词与工具权限。',
          `<button class="btn primary" data-new-workspace>${icon('plus', 15)} 新建工作区</button>`)}
        <div class="page-toolbar">
          <span class="badge">${fmtNum(workspaces.length)} 个工作区</span>
          <span class="badge">${fmtNum(sessions.filter((s) => !s.archived).length)} 个会话</span>
          ${runningCount ? `<span class="badge brass">${fmtNum(runningCount)} 个正在运行</span>` : ''}
        </div>
        <div class="settings-stack">
          <section class="panel">
            <div class="panel-head"><h2>全部工作区</h2><span class="panel-note">点击工作区查看其中的会话</span></div>
            ${workspaces.length ? `<div class="list-rows">${workspaceRows}</div>` : emptyHtml('folder', '还没有工作区', '添加一个本机目录，作为会话和配置的根。', `<button class="btn primary" data-new-workspace>${icon('plus', 15)} 新建工作区</button>`)}
          </section>
        </div>
      </div></div>`;
    }

    function onHomeClick(e) {
      if (e.target.closest('[data-new-workspace]')) {
        e.preventDefault();
        openNewWorkspace();
        return;
      }
      if (e.target.closest('[data-new-session]')) {
        e.preventDefault();
        openNewSession({});
        return;
      }
      const newIn = e.target.closest('[data-new-in]');
      if (newIn) {
        e.preventDefault();
        openNewSession({ cwd: newIn.getAttribute('data-new-in') });
        return;
      }
      const menuBtn = e.target.closest('[data-project-menu]');
      if (menuBtn) {
        e.preventDefault();
        const p = projectList.find((x) => x.id === menuBtn.getAttribute('data-project-menu'));
        if (p) openWorkspaceMenu(menuBtn, p, { onChanged: load, onRemoved: load });
        return;
      }
      const open = e.target.closest('[data-open-workspace]');
      if (open && !e.target.closest('button, a')) {
        navigate('#/workspace/' + encodeURIComponent(open.getAttribute('data-open-workspace')));
      }
    }

    function onHomeKey(e) {
      if (e.key !== 'Enter' && e.key !== ' ') return;
      const row = e.target.closest && e.target.closest('[data-open-workspace]');
      if (!row || e.target !== row) return;
      e.preventDefault();
      navigate('#/workspace/' + encodeURIComponent(row.getAttribute('data-open-workspace')));
    }

    el.addEventListener('click', onHomeClick);
    el.addEventListener('keydown', onHomeKey);
    await load();
    return () => { disposed = true; el.removeEventListener('click', onHomeClick); el.removeEventListener('keydown', onHomeKey); };
  }

  // ---------- single workspace ----------
  const WS_POLICY_MODES = [
    { id: 'deny', title: '拒绝', desc: '白名单之外的操作直接拒绝。只读白名单中的简单命令可以直接运行，写入与执行请求不会被执行。' },
    { id: 'ai_approval', title: 'AI 审批', desc: '白名单之外的操作先交给审批模型判断：模型只允许或拒绝；拒绝时主代理会转交给你在会话中确认，确认等待 30 秒超时按拒绝处理；子代理直接拒绝。' },
    { id: 'unrestricted', title: '不限制', desc: '所有工具调用都直接执行，不再请求确认。只适合你完全信任的任务与工作目录。' },
  ];
  const WS_BUILTIN_TOOLS = [
    { name: 'bash', title: '执行命令', desc: '在会话工作目录中运行 shell 命令' },
    { name: 'agent', title: '子代理', desc: '派生子代理并行处理子任务' },
    { name: 'toolbox', title: '工具检索', desc: '查看 MCP 工具的参数结构并按需调用' },
    { name: 'skill', title: '技能', desc: '读取并使用本工作区可用的技能' },
  ];

  const INHERIT_ON_NULL_KEYS = ['tools.mcp_servers', 'skills.enabled'];

  function wsSettingPanelHead(title, note, key, isProject, badgeHtml) {
    const noteText = isProject ? '此工作区已单独设置' : (note || '');
    return `<div class="panel-head"><div class="panel-head-title"><h2>${esc(title)}</h2>${badgeHtml || ''}</div>${noteText ? `<span class="row-sub">${esc(noteText)}</span>` : ''}${isProject ? `<button type="button" class="btn ghost sm" data-reset-key="${key}">恢复继承</button>` : ''}</div>`;
  }

  function mountWorkspaceSettings(pane, project) {
    const pid = project.id;
    let disposed = false;
    let loading = true;
    let loadError = null;
    let saveError = '';
    let view = null;
    let mcpServers = [];
    let skills = [];
    let pending = {};
    let saving = false;

    const effective = (key) => {
      if (key in pending) return pending[key];
      return view ? readPath(view.config, key) : undefined;
    };
    const markPending = (key, value) => {
      const base = view ? readPath(view.config, key) : undefined;
      if (JSON.stringify(base) === JSON.stringify(value)) delete pending[key];
      else pending[key] = value;
      saveError = '';
      updateSaveBar();
    };
    pane.__isDirty = () => Object.keys(pending).length > 0;
    const setError = (msg) => {
      saveError = msg || '';
      updateSaveBar();
    };
    const updateSaveBar = () => {
      if (!pane || !pane.isConnected) return;
      const n = Object.keys(pending).length;
      const bar = pane.querySelector('.save-bar');
      if (bar) {
        bar.classList.toggle('is-dirty', n > 0);
        const msg = bar.querySelector('[data-save-msg]');
        if (msg) msg.textContent = n ? `${n} 项未保存的更改` : '所有更改已保存';
        const discard = bar.querySelector('[data-discard-config]');
        const save = bar.querySelector('[data-save-config]');
        if (discard) discard.disabled = !n || saving;
        if (save) {
          save.disabled = !n || saving;
          if (saving) save.setAttribute('data-saving', '1'); else save.removeAttribute('data-saving');
          save.textContent = saving ? '正在保存…' : '保存更改';
        }
      }
      const err = pane.querySelector('#ws-settings-error');
      if (err) {
        if (saveError) { err.textContent = saveError; err.classList.add('is-visible'); }
        else { err.textContent = ''; err.classList.remove('is-visible'); }
      }
    };

    function render() {
      if (disposed || !pane.isConnected) return;
      if (loading) { pane.innerHTML = loadingHtml('正在加载工作区设置…'); return; }
      if (loadError) {
        pane.innerHTML = errorHtml(loadError);
        const b = pane.querySelector('[data-retry]');
        if (b) b.addEventListener('click', boot);
        return;
      }
      const mode = effective('policy.mode');
      const modeSource = sourceOf(view, 'policy.mode');
      const toolsVal = effective('tools.enabled');
      const enabledTools = Array.isArray(toolsVal) ? toolsVal : [];
      const toolsSource = sourceOf(view, 'tools.enabled');
      const mcpVal = effective('tools.mcp_servers');
      const explicitMcp = Array.isArray(mcpVal);
      const selectedMcp = explicitMcp ? mcpVal : mcpServers.filter((s) => s.enabled).map((s) => s.name);
      const mcpSource = sourceOf(view, 'tools.mcp_servers');
      const skillsVal = effective('skills.enabled');
      const explicitSkills = Array.isArray(skillsVal);
      const selectedSkills = explicitSkills ? skillsVal : skills.filter((s) => s.enabled).map((s) => s.name);
      const skillsSource = sourceOf(view, 'skills.enabled');
      const enabledMcpCount = mcpServers.filter((s) => s.enabled).length;
      const validSelectedMcp = explicitMcp ? selectedMcp.filter((name) => mcpServers.some((s) => s.name === name)) : selectedMcp;
      const staleMcpCount = explicitMcp ? selectedMcp.length - validSelectedMcp.length : 0;
      const disabledSelectedMcp = explicitMcp ? validSelectedMcp.filter((name) => {
        const server = mcpServers.find((s) => s.name === name);
        return server && !server.enabled;
      }).length : 0;
      const effectiveMcpCount = validSelectedMcp.length - disabledSelectedMcp;
      const enabledSkillsCount = skills.filter((s) => s.enabled).length;
      const validSelectedSkills = explicitSkills ? selectedSkills.filter((name) => skills.some((s) => s.name === name)) : selectedSkills;
      const staleSkillsCount = explicitSkills ? selectedSkills.length - validSelectedSkills.length : 0;
      const mcpModeBadge = `<span class="badge ${explicitMcp ? 'brass' : 'pine'}">${explicitMcp ? '自定义范围' : '继承全局'}</span>`;
      const skillsModeBadge = `<span class="badge ${explicitSkills ? 'brass' : 'pine'}">${explicitSkills ? '自定义范围' : '继承技能库'}</span>`;
      pane.innerHTML = `<div class="settings-stack ws-settings-stack">
        <div class="login-error" id="ws-settings-error" role="alert"></div>
        <section class="panel">
          ${wsSettingPanelHead('权限模式', '继承默认值', 'policy.mode', modeSource === 'project')}
          <div class="panel-body"><div class="mode-cards">${WS_POLICY_MODES.map((m) => `<button type="button" class="mode-card ${mode === m.id ? 'is-selected' : ''}" data-policy-mode="${m.id}">
            <span class="mode-name">${esc(m.title)}</span><span class="mode-desc">${esc(m.desc)}</span></button>`).join('')}</div>
          <div class="row-sub" style="margin-top:8px">子代理的工具调用始终使用 AI 审批，拒绝时直接拒绝，不会交回给你确认。</div></div>
        </section>
        <section class="panel">
          ${wsSettingPanelHead('启用的内置工具', '继承默认值', 'tools.enabled', toolsSource === 'project')}
          <div class="panel-body"><div class="check-list">${WS_BUILTIN_TOOLS.map((t) => `<label class="check-row">
            <input type="checkbox" data-cfg-key="tools.enabled" data-kind="checkbox-group" value="${t.name}" ${enabledTools.includes(t.name) ? 'checked' : ''}>
            <span class="check-main"><span class="check-title"><code>${t.name}</code> ${esc(t.title)}</span><span class="check-desc">${esc(t.desc)}</span></span>
          </label>`).join('')}</div>
          <div class="row-sub" style="margin-top:8px">关闭全部工具后，模型只能对话，不能读取文件或执行命令。子代理继承这里的工具、MCP 与技能范围，但不能再次派生子代理。</div></div>
        </section>
        <section class="panel">
          ${wsSettingPanelHead('MCP 服务范围', '', 'tools.mcp_servers', mcpSource === 'project' && explicitMcp, mcpModeBadge)}
          <div class="panel-body">
            <div class="scope-status ${explicitMcp ? 'is-custom' : 'is-inherit'}">
              <div class="scope-status-head">
                <span class="scope-status-title">${explicitMcp ? (validSelectedMcp.length ? (effectiveMcpCount ? `当前只使用下面勾选的 ${effectiveMcpCount} 个 MCP 服务` : '当前没有可用的 MCP 服务') : '当前不使用任何 MCP 工具') : (enabledMcpCount ? `当前使用全部全局已启用的 MCP 服务（${enabledMcpCount} 个）` : '当前没有全局已启用的 MCP 服务')}</span>
              </div>
              <div class="scope-status-desc">${explicitMcp
                ? (validSelectedMcp.length ? (effectiveMcpCount ? '只有这里勾选、且在全局已启用的服务会生效；全局已启用但未勾选的服务不会提供给本工作区。' : '勾选的服务在「MCP」页面都被全局禁用了，所以本工作区目前无法使用任何 MCP 工具。') : '下面一个服务都没有勾选，所以本工作区的模型无法调用任何 MCP 工具。勾选需要的服务，或关闭下方开关改为继承全局。')
                : '本工作区没有单独限制 MCP 范围。在「MCP」页面启用或禁用服务会直接影响这里，下面列表只是全局状态的预览。'}</div>
              ${disabledSelectedMcp ? `<div class="scope-status-warn">注意：已勾选的服务中有 ${disabledSelectedMcp} 个在「MCP」页面被全局禁用，它们不会生效。</div>` : ''}
              ${staleMcpCount ? `<div class="scope-status-warn">注意：本工作区还记录了 ${staleMcpCount} 个已不存在的服务名，它们不会生效。</div>` : ''}
            </div>
            <label class="scope-toggle-row">
              <span class="scope-toggle-text">
                <span class="field-label">自定义本工作区的 MCP 范围</span>
                <span class="field-hint">关闭 = 继承全局（使用全部全局已启用的服务）；开启 = 只使用下面勾选的服务。</span>
              </span>
              <span class="switch"><input type="checkbox" id="ws-mcp-explicit" ${explicitMcp ? 'checked' : ''}><span class="switch-track"></span></span>
            </label>
            <div class="scope-list-label">全局 MCP 服务 <span class="row-sub">${explicitMcp ? '（勾选本工作区要使用的服务）' : '（继承时自动使用全局已启用的服务）'}</span></div>
            ${mcpServers.length ? `<div class="check-list">${mcpServers.map((s) => {
              const checked = selectedMcp.includes(s.name);
              return `<label class="check-row ${explicitMcp ? '' : 'is-muted'}">
                <input type="checkbox" data-cfg-key="tools.mcp_servers" data-kind="checkbox-group" value="${esc(s.name)}" ${checked ? 'checked' : ''} ${explicitMcp ? '' : 'disabled'}>
                <span class="check-main"><span class="check-title">${esc(s.name)} ${s.enabled ? '' : '<span class="badge">全局已禁用</span>'}${explicitMcp && !s.enabled && checked ? ' <span class="badge brass">勾选不生效</span>' : ''} <span class="badge outline">${s.transport === 'http' ? 'HTTP' : 'stdio'}</span></span><span class="check-desc">${esc(s.description || s.url || s.command || '')}</span></span>
              </label>`;
            }).join('')}</div>` : '<div class="row-sub">还没有 MCP 服务，可以在「MCP」页面添加。</div>'}
          </div>
        </section>
        <section class="panel">
          ${wsSettingPanelHead('技能范围', '', 'skills.enabled', skillsSource === 'project' && explicitSkills, skillsModeBadge)}
          <div class="panel-body">
            <div class="scope-status ${explicitSkills ? 'is-custom' : 'is-inherit'}">
              <div class="scope-status-head">
                <span class="scope-status-title">${explicitSkills ? (validSelectedSkills.length ? `当前只使用下面勾选的 ${validSelectedSkills.length} 个技能` : '当前不使用任何技能') : (enabledSkillsCount ? `当前使用技能库中已启用的 ${enabledSkillsCount} 个技能` : '当前没有技能库已启用的技能')}</span>
              </div>
              <div class="scope-status-desc">${explicitSkills
                ? (validSelectedSkills.length ? '这里只使用勾选的技能，并且会覆盖技能库的启用状态：技能库里已禁用的技能，在这里勾选后本工作区仍可使用；技能库里已启用但未勾选的技能，本工作区不会使用。' : '下面一个技能都没有勾选，所以本工作区无法读取或调用任何技能。勾选需要的技能，或关闭下方开关改为继承技能库。')
                : '本工作区没有单独指定技能范围，在「技能」页面启用或禁用技能会直接影响这里。下面列表只是技能库状态的预览。'}</div>
              ${staleSkillsCount ? `<div class="scope-status-warn">注意：本工作区还记录了 ${staleSkillsCount} 个已不存在的技能名，它们不会生效。</div>` : ''}
            </div>
            <label class="scope-toggle-row">
              <span class="scope-toggle-text">
                <span class="field-label">自定义本工作区的技能范围</span>
                <span class="field-hint">关闭 = 继承技能库启用状态；开启 = 只使用下面勾选的技能（可覆盖技能库的启用/禁用）。</span>
              </span>
              <span class="switch"><input type="checkbox" id="ws-skills-explicit" ${explicitSkills ? 'checked' : ''}><span class="switch-track"></span></span>
            </label>
            <div class="scope-list-label">技能库 <span class="row-sub">${explicitSkills ? '（勾选本工作区要使用的技能）' : '（继承时自动使用技能库中已启用的技能）'}</span></div>
            ${skills.length ? `<div class="check-list">${skills.map((sk) => {
              const checked = selectedSkills.includes(sk.name);
              return `<label class="check-row ${explicitSkills ? '' : 'is-muted'}">
                <input type="checkbox" data-cfg-key="skills.enabled" data-kind="checkbox-group" value="${esc(sk.name)}" ${checked ? 'checked' : ''} ${explicitSkills ? '' : 'disabled'}>
                <span class="check-main"><span class="check-title">${esc(sk.name)} ${sk.enabled ? '' : '<span class="badge">技能库已禁用</span>'}${explicitSkills && !sk.enabled && checked ? ' <span class="badge pine">本工作区启用</span>' : ''}${explicitSkills && sk.enabled && !checked ? ' <span class="badge outline">本工作区已排除</span>' : ''}</span>${sk.description ? `<span class="check-desc">${esc(sk.description)}</span>` : ''}</span>
              </label>`;
            }).join('')}</div>` : '<div class="row-sub">还没有技能，可以在「技能」页面创建。</div>'}
          </div>
        </section>
        <div class="save-bar ${Object.keys(pending).length ? 'is-dirty' : ''}">
          <span class="save-msg" data-save-msg>${Object.keys(pending).length ? `${Object.keys(pending).length} 项未保存的更改` : '所有更改已保存'}</span>
          <button type="button" class="btn ghost" data-discard-config>放弃更改</button>
          <button type="button" class="btn primary" data-save-config>保存更改</button>
        </div>
      </div>`;
      updateSaveBar();
    }

    async function save() {
      const keys = Object.keys(pending);
      if (!keys.length || saving) return;
      saving = true;
      setError('');
      updateSaveBar();
      let failure = null;
      for (const key of keys) {
        try {
          let res;
          if (INHERIT_ON_NULL_KEYS.includes(key) && pending[key] == null) {
            const qs = new URLSearchParams();
            qs.set('scope', 'project');
            qs.set('project_id', pid);
            qs.set('key', key);
            res = await api('/config?' + qs.toString(), { method: 'DELETE' });
          } else {
            res = await api('/config', { method: 'PATCH', body: { scope: 'project', project_id: pid, key, value: pending[key] } });
          }
          view = res;
          delete pending[key];
        } catch (err) {
          failure = err;
          break;
        }
      }
      if (disposed) return;
      saving = false;
      if (failure) {
        const hint = failure.code === 'EMA_UNKNOWN_KEY' ? '配置项名称不被识别。' : (failure.message || '保存失败');
        setError(`保存失败：${hint}`);
        toast(saveError, 'error');
        try { view = await api('/config?project_id=' + encodeURIComponent(pid)); } catch (e) {}
      } else {
        toast('工作区设置已保存', 'success');
        if (E.app && E.app.onConfigChanged) E.app.onConfigChanged();
      }
      render();
    }

    async function resetKey(key) {
      try {
        const qs = new URLSearchParams();
        qs.set('scope', 'project');
        qs.set('project_id', pid);
        qs.set('key', key);
        const res = await api('/config?' + qs.toString(), { method: 'DELETE' });
        if (disposed) return;
        view = res;
        delete pending[key];
        toast('已恢复继承全局值', 'success');
        render();
        if (E.app && E.app.onConfigChanged) E.app.onConfigChanged();
      } catch (err) {
        setError(err.message || '恢复继承失败');
        toast(saveError, 'error');
      }
    }

    pane.addEventListener('click', (e) => {
      const reset = e.target.closest('[data-reset-key]');
      if (reset) { resetKey(reset.getAttribute('data-reset-key')); return; }
      const modeCard = e.target.closest('[data-policy-mode]');
      if (modeCard) { markPending('policy.mode', modeCard.getAttribute('data-policy-mode')); render(); return; }
      if (e.target.closest('[data-discard-config]')) { pending = {}; saveError = ''; render(); return; }
      if (e.target.closest('[data-save-config]')) { save(); return; }
    });
    pane.addEventListener('change', (e) => {
      const target = e.target;
      if (target.id === 'ws-mcp-explicit') {
        markPending('tools.mcp_servers', target.checked ? mcpServers.filter((s) => s.enabled).map((s) => s.name) : null);
        render();
        return;
      }
      if (target.id === 'ws-skills-explicit') {
        markPending('skills.enabled', target.checked ? skills.filter((s) => s.enabled).map((s) => s.name) : null);
        render();
        return;
      }
      const key = target.getAttribute && target.getAttribute('data-cfg-key');
      if (key && target.getAttribute('data-kind') === 'checkbox-group') {
        const boxes = Array.from(pane.querySelectorAll(`[data-cfg-key="${key}"][data-kind="checkbox-group"]`));
        markPending(key, boxes.filter((b) => b.checked).map((b) => b.value));
        if (INHERIT_ON_NULL_KEYS.includes(key)) render();
      }
    });

    async function boot() {
      loading = true;
      loadError = null;
      pane.innerHTML = loadingHtml('正在加载工作区设置…');
      try {
        const res = await Promise.all([
          api('/config?project_id=' + encodeURIComponent(pid)),
          api('/mcp/servers?limit=500'),
          api('/skills'),
        ]);
        if (disposed) return;
        view = res[0];
        mcpServers = Array.isArray(res[1]) ? res[1] : [];
        skills = Array.isArray(res[2]) ? res[2] : [];
        loading = false;
      } catch (err) {
        if (disposed) return;
        loading = false;
        loadError = err;
      }
      render();
    }
    boot();
    return () => { disposed = true; delete pane.__isDirty; };
  }

  async function mountWorkspace(el, ctx) {
    const projectId = ctx && ctx.route ? ctx.route.id : '';
    const q = ctx && ctx.query ? ctx.query : {};
    let tab = (q.tab === 'prompts' || q.tab === 'settings') ? q.tab : 'sessions';
    let disposed = false;
    let project = null;
    let sessions = [];
    let filter = 'all';
    let query = '';
    let cleanupPane = null;
    let promptPane = null;
    let loadError = null;

    const navigate = (hash) => { if (E.app && E.app.navigate) E.app.navigate(hash); };
    const page = () => el.querySelector('.page');
    const filtered = () => {
      const ql = query.trim().toLowerCase();
      return sessions.filter((s) => {
        if (s.kind === 'role') return false;
        if (filter === 'pinned' && !s.pinned) return false;
        if (filter === 'archived' && !s.archived) return false;
        if (filter === 'running' && (s.archived || !isRunning(s.id))) return false;
        if (filter === 'all' && s.archived) return false;
        if (ql) {
          const hay = `${s.title || ''} ${s.cwd || ''} ${s.id || ''}`.toLowerCase();
          if (!hay.includes(ql)) return false;
        }
        return true;
      });
    };

    function applyTopbar() {
      if (!project) return;
      const topbar = $('#topbar');
      if (topbar) {
        const title = topbar.querySelector('.topbar-title');
        const sub = topbar.querySelector('.topbar-sub');
        if (title) title.textContent = basename(project.root) || project.root;
        if (sub) sub.textContent = project.root;
      }
      document.title = `${basename(project.root) || '工作区'} · EMA`;
    }

    function clearPane() {
      if (cleanupPane) { try { cleanupPane(); } catch (e) {} cleanupPane = null; }
      promptPane = null;
    }

    function sessionsPaneHtml() {
      const list = filtered();
      return `<div class="page-toolbar">
        <div class="seg-control" role="tablist" aria-label="会话筛选">
          <button type="button" class="${filter === 'all' ? 'is-active' : ''}" data-filter="all" role="tab" aria-selected="${filter === 'all'}">全部</button>
          <button type="button" class="${filter === 'pinned' ? 'is-active' : ''}" data-filter="pinned" role="tab" aria-selected="${filter === 'pinned'}">置顶</button>
          <button type="button" class="${filter === 'running' ? 'is-active' : ''}" data-filter="running" role="tab" aria-selected="${filter === 'running'}">运行中</button>
          <button type="button" class="${filter === 'archived' ? 'is-active' : ''}" data-filter="archived" role="tab" aria-selected="${filter === 'archived'}">已归档</button>
        </div>
        <input class="input search-input" id="session-search" type="search" placeholder="搜索会话" value="${esc(query)}" autocomplete="off" aria-label="搜索会话">
        <span class="spacer"></span>
        <span class="badge">${fmtNum(list.length)} 条</span>
      </div>
      <section class="panel">
        ${list.length ? `<div class="row-list">${list.map((s) => `<div class="row-item is-clickable ${isRunning(s.id) ? 'is-running' : ''}" data-open-session="${esc(s.id)}" role="button" tabindex="0">
          <span class="row-icon">${icon('message', 16)}</span>
          <div class="row-main">
            <div class="row-title">${esc(sessionTitle(s))}${s.pinned ? ' <span class="badge outline">置顶</span>' : ''}${s.archived ? ' <span class="badge">已归档</span>' : ''}</div>
            <div class="row-sub">${fmtRelative(s.updated_at || s.created_at)} · ${fmtNum(s.message_count || 0)} 条消息</div>
          </div>
          <div class="row-actions">
            <button type="button" class="icon-btn sm" data-session-menu="${esc(s.id)}" aria-label="会话操作">${icon('more', 16)}</button>
          </div>
          <span class="row-chevron">${icon('chevronRight', 16)}</span>
        </div>`).join('')}</div>` : emptyHtml('message', query.trim() ? '没有匹配的会话' : (filter === 'archived' ? '没有已归档的会话' : filter === 'pinned' ? '没有置顶的会话' : filter === 'running' ? '没有运行中的会话' : '这个工作区还没有会话'), query.trim() ? '换一个关键词试试。' : '让代理读取这个目录，开始第一段对话。', `<button type="button" class="btn primary" data-new-session>${icon('plus', 15)} 在此新建会话</button>`)}
      </section>`;
    }

    function renderSessionsPane(pane) {
      pane.innerHTML = sessionsPaneHtml();
      const search = pane.querySelector('#session-search');
      if (search) search.addEventListener('input', () => {
        query = search.value;
        const pos = search.selectionStart;
        renderSessionsPane(pane);
        const next = pane.querySelector('#session-search');
        if (next) {
          next.focus();
          try { next.setSelectionRange(pos, pos); } catch (e) {}
        }
      });
    }

    function updateTabUI() {
      const p = page();
      if (!p) return;
      p.querySelectorAll('[data-ws-tab]').forEach((b) => {
        const active = b.getAttribute('data-ws-tab') === tab;
        b.classList.toggle('is-active', active);
        b.setAttribute('aria-selected', active ? 'true' : 'false');
      });
      const note = p.querySelector('#ws-tab-note');
      if (note) {
        if (tab === 'sessions') note.textContent = `${fmtNum(filtered().length)} 条会话`;
        else if (tab === 'prompts') note.textContent = '仅作用于当前工作区，覆盖同名全局片段';
        else note.textContent = '权限、内置工具、MCP 与技能范围';
      }
    }

    function mountTabBody() {
      const p = page();
      if (!p) return;
      clearPane();
      const body = p.querySelector('#ws-tab-body');
      if (!body) return;
      body.innerHTML = '';
      const pane = document.createElement('div');
      pane.className = 'ws-pane';
      body.appendChild(pane);
      updateTabUI();
      if (tab === 'sessions') { renderSessionsPane(pane); return; }
      if (tab === 'prompts') {
        promptPane = pane;
        Promise.resolve(mountPrompts(pane, { embedded: true, projectId })).then((cleanup) => {
          if (pane.isConnected) cleanupPane = cleanup;
          else if (typeof cleanup === 'function') { try { cleanup(); } catch (e) {} }
        }).catch((err) => {
          if (pane.isConnected) pane.innerHTML = errorHtml(err);
        });
        return;
      }
      if (tab === 'settings') {
        promptPane = pane;
        cleanupPane = mountWorkspaceSettings(pane, project);
        return;
      }
    }

    async function switchTab(next) {
      if (next === tab) return;
      if (promptPane && promptPane.__isDirty && promptPane.__isDirty()) {
        const isPrompts = tab === 'prompts';
        const ok = await confirmDialog({
          title: isPrompts ? '放弃未保存的提示词更改？' : '放弃未保存的工作区设置？',
          message: isPrompts ? '切换页签会丢失当前工作区提示词尚未保存的修改。' : '切换页签会丢失当前工作区设置尚未保存的修改。',
          confirmLabel: '放弃更改',
          danger: true,
        });
        if (!ok) return;
      }
      tab = next;
      const hash = '#/workspace/' + encodeURIComponent(projectId) + (tab === 'sessions' ? '' : '?tab=' + tab);
      try { history.replaceState(null, '', hash); } catch (e) {}
      mountTabBody();
    }

    function render() {
      if (disposed) return;
      if (loadError) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(loadError)}</div></div>`;
        const b = el.querySelector('[data-retry]');
        if (b) b.addEventListener('click', load);
        return;
      }
      if (!project) { el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载工作区…')}</div></div>`; return; }
      applyTopbar();
      el.innerHTML = `<div class="page-scroll"><div class="page">
        <div class="ws-crumb"><button type="button" class="btn ghost sm" data-back-home>${icon('arrowLeft', 15)} 工作区</button></div>
        <div class="page-head">
          <div><h1>${esc(basename(project.root) || project.root)}</h1><p class="page-desc ws-root-path">${icon('folder', 13)} ${esc(project.root)}</p></div>
          <div class="page-head-actions">
            <button type="button" class="btn primary" data-new-session>${icon('plus', 15)} 在此新建会话</button>
            <button type="button" class="icon-btn" data-project-menu="${esc(project.id)}" aria-label="工作区操作">${icon('more', 18)}</button>
          </div>
        </div>
        <div class="page-toolbar ws-toolbar">
          <div class="seg-control ws-tabs" role="tablist" aria-label="工作区页签">
            <button type="button" class="${tab === 'sessions' ? 'is-active' : ''}" data-ws-tab="sessions" role="tab">会话</button>
            <button type="button" class="${tab === 'prompts' ? 'is-active' : ''}" data-ws-tab="prompts" role="tab">提示词</button>
            <button type="button" class="${tab === 'settings' ? 'is-active' : ''}" data-ws-tab="settings" role="tab">设置</button>
          </div>
          <span class="spacer"></span>
          <span class="row-sub ws-tab-note" id="ws-tab-note"></span>
        </div>
        <div id="ws-tab-body"></div>
      </div></div>`;
      mountTabBody();
    }

    async function load() {
      loadError = null;
      try {
        const res = await Promise.all([
          api('/projects'),
          api('/sessions?all=1&limit=300'),
        ]);
        if (disposed) return;
        const projects = Array.isArray(res[0]) ? res[0] : [];
        sessions = (Array.isArray(res[1]) ? res[1] : []).filter((s) => s.kind !== 'role');
        const found = projects.map((x) => (x.project ? x.project : x)).find((p) => p.id === projectId);
        if (!found) {
          el.innerHTML = `<div class="page-scroll"><div class="page">${emptyHtml('folder', '找不到这个工作区', '它可能已经被移除，回到工作区列表重新选择。', `<button type="button" class="btn primary" data-back-home>返回工作区</button>`)}</div></div>`;
          return;
        }
        project = found;
        sessions = sessions.filter((s) => s.project_id === projectId || (s.cwd && project.root && (s.cwd === project.root || s.cwd.startsWith(project.root.replace(/\/+$/, '') + '/'))));
        sessions.sort((a, b) => (parseTime(b.updated_at || b.created_at) || 0) - (parseTime(a.updated_at || a.created_at) || 0));
        render();
      } catch (err) {
        if (disposed) return;
        loadError = err;
        render();
      }
    }

    async function refreshOne(id) {
      try { await api('/sessions/' + encodeURIComponent(id)); } catch (e) {}
      await load();
    }

    el.addEventListener('click', (e) => {
      if (e.target.closest('[data-back-home]')) { navigate('#/'); return; }
      const tabBtn = e.target.closest('[data-ws-tab]');
      if (tabBtn) { switchTab(tabBtn.getAttribute('data-ws-tab')); return; }
      const filterBtn = e.target.closest('[data-filter]');
      if (filterBtn) {
        filter = filterBtn.getAttribute('data-filter');
        if (tab === 'sessions') {
          const p = el.querySelector('.ws-pane');
          if (p) renderSessionsPane(p);
          updateTabUI();
        }
        return;
      }
      if (e.target.closest('[data-new-session]')) { if (project) createSessionInWorkspace(project); return; }
      const projMenu = e.target.closest('[data-project-menu]');
      if (projMenu && project) {
        e.stopPropagation();
        openWorkspaceMenu(projMenu, project, { onChanged: load });
        return;
      }
      const menuBtn = e.target.closest('[data-session-menu]');
      if (menuBtn) {
        e.stopPropagation();
        const s = sessions.find((x) => x.id === menuBtn.getAttribute('data-session-menu'));
        if (s) openSessionMenu(menuBtn, s, { onChanged: () => refreshOne(s.id) });
        return;
      }
      const open = e.target.closest('[data-open-session]');
      if (open) { navigate('#/chat/' + encodeURIComponent(open.getAttribute('data-open-session'))); return; }
    });
    el.addEventListener('keydown', (e) => {
      if (e.key !== 'Enter' && e.key !== ' ') return;
      const open = e.target.closest('[data-open-session]');
      if (open && e.target === open) {
        e.preventDefault();
        navigate('#/chat/' + encodeURIComponent(open.getAttribute('data-open-session')));
      }
    });

    // Refresh the workspace sessions pane live while the "running" filter is
    // active; skip other filters so an in-progress search input is not disturbed.
    const offWs = (E.ws && E.ws.onMessage) ? E.ws.onMessage((msg) => {
      if (disposed || !msg || (msg.type !== 'session_status' && msg.type !== 'session_statuses')) return;
      if (tab !== 'sessions' || filter !== 'running') return;
      const pane = el.querySelector('.ws-pane');
      if (pane) renderSessionsPane(pane);
      updateTabUI();
    }) : null;

    await load();
    return () => {
      disposed = true;
      if (typeof offWs === 'function') { try { offWs(); } catch (e) {} }
      clearPane();
    };
  }

  // ---------- prompt segments ----------
  async function mountPrompts(el, ctx) {
    const opts = ctx || {};
    const embedded = !!opts.embedded;
    let disposed = false;
    let projects = [];
    let variables = [];
    let scope = embedded ? 'project' : 'global';
    let projectId = embedded ? (opts.projectId || '') : '';
    let segments = [];
    let selectedId = null;
    let draft = null;
    let dirty = false;
    let loading = true;
    let loadError = null;
    const page = () => embedded ? el : el.querySelector('.page');
    el.__isDirty = () => dirty;

    const query = !embedded && ctx && ctx.query ? ctx.query : {};
    if (!embedded && query.project) { scope = 'project'; projectId = query.project; }

    function scopeParams() {
      const p = new URLSearchParams();
      p.set('scope', scope);
      if (scope === 'project') p.set('project_id', projectId);
      return p;
    }
    function currentProject() {
      return projects.find((x) => (x.project ? x.project.id : x.id) === projectId);
    }

    async function boot() {
      if (embedded) el.innerHTML = loadingHtml('正在加载提示词…');
      else el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载提示词…')}</div></div>`;
      try {
        const [projs, vars] = await Promise.all([embedded ? Promise.resolve([]) : api('/projects'), api('/prompts/variables')]);
        projects = Array.isArray(projs) ? projs : [];
        variables = Array.isArray(vars) ? vars : [];
      } catch (err) {
        if (disposed) return;
        if (embedded) el.innerHTML = errorHtml(err);
        else el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(err)}</div></div>`;
        const b = el.querySelector('[data-retry]');
        if (b) b.addEventListener('click', boot);
        return;
      }
      if (!embedded && scope === 'project' && !projects.some((x) => (x.project ? x.project.id : x.id) === projectId)) {
        if (projects.length) projectId = projects[0].project ? projects[0].project.id : projects[0].id;
        else { scope = 'global'; projectId = ''; }
      }
      await loadSegments();
    }

    async function loadSegments(keepId) {
      loading = true;
      loadError = null;
      if (!page()) { boot(); return; }
      try {
        const res = await api('/prompts?' + scopeParams().toString());
        segments = Array.isArray(res) ? res : [];
        loading = false;
      } catch (err) {
        loading = false;
        loadError = err;
        render();
        return;
      }
      if (disposed) return;
      const wanted = keepId || selectedId;
      const found = segments.find((s) => s.id === wanted);
      selectedId = found ? found.id : (segments[0] ? segments[0].id : null);
      syncDraft();
      dirty = false;
      render();
    }

    function syncDraft() {
      const seg = segments.find((s) => s.id === selectedId);
      draft = seg ? { title: seg.title, tag: seg.tag, content: seg.content, enabled: seg.enabled } : null;
    }

    function markDirty() {
      dirty = true;
      const btn = page() && page().querySelector('[data-save-prompt]');
      if (btn) btn.disabled = false;
      const tag = page() && page().querySelector('#prompt-dirty');
      if (tag) tag.style.display = 'inline-flex';
    }
    function markClean() {
      dirty = false;
      const btn = page() && page().querySelector('[data-save-prompt]');
      if (btn) btn.disabled = true;
      const tag = page() && page().querySelector('#prompt-dirty');
      if (tag) tag.style.display = 'none';
    }
    function setEditorError(msg) {
      const box = page() && page().querySelector('#prompt-error');
      if (!box) return;
      if (!msg) { box.classList.remove('is-visible'); box.textContent = ''; return; }
      box.textContent = msg;
      box.classList.add('is-visible');
    }

    function renderListHtml() {
      if (!segments.length) {
        return `<div class="empty-state" style="padding:28px 14px"><p style="margin-bottom:12px">${embedded ? '这个工作区还没有提示词片段。' : '这个范围还没有提示词片段。'}</p><button class="btn ghost sm" data-new-seg>新建片段</button></div>`;
      }
      return segments.map((seg, idx) => {
        const isSel = seg.id === selectedId;
        return `<div class="seg-item ${isSel ? 'is-selected' : ''} ${seg.enabled ? '' : 'is-off'}" data-seg="${esc(seg.id)}" tabindex="0" role="button">
          <div class="seg-item-top">
            <span class="seg-title">${esc(seg.title)}</span>
            ${seg.enabled ? '' : '<span class="badge">已禁用</span>'}
            <div class="seg-controls">
              <button type="button" data-move="up" ${idx === 0 ? 'disabled' : ''} aria-label="上移">${icon('chevUp', 13)}</button>
              <button type="button" data-move="down" ${idx === segments.length - 1 ? 'disabled' : ''} aria-label="下移">${icon('chevDown', 13)}</button>
            </div>
          </div>
          <div class="seg-sub">${seg.tag ? '#' + esc(seg.tag) : '前言'}${seg.builtin ? ' · 内置' : ''} · ${fmtNum((seg.content || '').length)} 字符</div>
        </div>`;
      }).join('');
    }

    function renderEditorHtml() {
      const seg = segments.find((s) => s.id === selectedId);
      if (!seg || !draft) {
        return emptyHtml('fileText', '选择一个片段', '从左侧选择提示词片段进行编辑，或新建一个片段。', `<button class="btn primary" data-new-seg>${icon('plus', 15)} 新建片段</button>`);
      }
      return `<section class="panel"><div class="panel-body prompt-editor">
        <div class="prompt-editor-head">
          <div>
            <h2>${esc(seg.title)}</h2>
            <div class="row-sub">${seg.builtin ? '内置片段' : '自定义片段'} · 更新于 ${esc(fmtRelative(seg.updated_at))}</div>
          </div>
          <div class="row-actions">
            <span class="badge brass" id="prompt-dirty" style="display:${dirty ? 'inline-flex' : 'none'}">有未保存更改</span>
            <button class="btn ghost sm" data-delete-prompt>${icon('trash', 14)} 删除</button>
            <button class="btn primary sm" data-save-prompt ${!dirty ? 'disabled' : ''}>保存更改</button>
          </div>
        </div>
        <div class="login-error" id="prompt-error" role="alert"></div>
        <div class="form-row">
          <label class="field"><span class="field-label">标题</span>
            <input class="input" id="prompt-title" value="${esc(draft.title)}" autocomplete="off">
            <span class="field-hint">标题在同一范围内唯一，项目片段会覆盖同名的全局片段。</span>
          </label>
          <label class="field"><span class="field-label">标签</span>
            <input class="input mono" id="prompt-tag" value="${esc(draft.tag)}" placeholder="preamble" autocomplete="off">
            <span class="field-hint">小写字母、数字、下划线或连字符；只有第一个片段可以为空。</span>
          </label>
        </div>
        <div class="prompt-meta-row">
          <label class="switch" title="启用或禁用该片段">
            <input type="checkbox" id="prompt-enabled" ${draft.enabled ? 'checked' : ''}>
            <span class="switch-track"></span>
          </label>
          <span class="field-label">${draft.enabled ? '已启用，会注入到系统提示词' : '已禁用，不会发送给模型'}</span>
        </div>
        <label class="field"><span class="field-label">内容</span>
          <textarea class="textarea prompt-content-area" id="prompt-content" spellcheck="false">${esc(draft.content)}</textarea>
        </label>
        <div class="field">
          <span class="field-label">插入变量</span>
          <div class="var-chips">
            ${variables.map((v) => `<button type="button" class="var-chip" data-var="{{${esc(v.name)}}}" title="${esc(v.description || '')}"><code>{{${esc(v.name)}}}</code></button>`).join('')}
          </div>
          <span class="field-hint">变量在组装时替换为实际值；保存时会校验变量名是否存在。</span>
        </div>
      </div></section>`;
    }

    function render() {
      if (!page()) return;
      const projOpts = projects.map((x) => {
        const p = x.project ? x.project : x;
        return `<option value="${esc(p.id)}" ${p.id === projectId ? 'selected' : ''}>${esc(basename(p.root) || p.root)} — ${esc(p.root)}</option>`;
      }).join('');
      const toolbar = embedded
        ? `<div class="page-toolbar ws-prompt-toolbar">
            <span class="spacer"></span>
            <button class="btn ghost sm" data-preview-prompt>${icon('eye', 14)} 预览组装结果</button>
            <button class="btn ghost sm" data-inherit-prompt>${icon('download', 14)} 从全局继承</button>
            <button class="icon-btn sm" data-prompt-more aria-label="更多操作">${icon('more', 16)}</button>
          </div>`
        : `<div class="page-toolbar">
            <span class="row-sub">全局片段作用于所有工作区。</span>
            <span class="spacer"></span>
            <button class="btn ghost sm" data-preview-prompt>${icon('eye', 14)} 预览组装结果</button>
            <button class="btn ghost sm" data-reset-prompt>${icon('refresh', 14)} 恢复默认</button>
          </div>`;

      let body = '';
      if (loading) body = loadingHtml('正在加载提示词…');
      else if (loadError) body = errorHtml(loadError);
      else if (!segments.length) {
        body = `<section class="panel">${emptyHtml('fileText', embedded ? '这个工作区还没有提示词片段' : '这个范围还没有提示词片段', scope === 'project' ? '可以从全局继承一份，也可以自己新建片段。' : '新建一个片段，告诉 EMA 在这个实例中如何工作。', `<div style="display:flex;gap:8px;justify-content:center"><button class="btn primary" data-new-seg>${icon('plus', 15)} 新建片段</button>${scope === 'project' ? '<button class="btn ghost" data-inherit-prompt>从全局继承</button>' : '<button class="btn ghost" data-reset-prompt>恢复默认</button>'}</div>`)}</section>`;
      } else {
        body = `<div class="split-editor">
          <div class="seg-list">${renderListHtml()}
            <button class="btn ghost sm" data-new-seg style="margin-top:8px;align-self:flex-start">${icon('plus', 14)} 新建片段</button>
          </div>
          <div>${renderEditorHtml()}</div>
        </div>`;
      }
      page().innerHTML = `${embedded ? '' : headHtml('提示词', '系统提示词由有序片段组装而成。全局片段作用于所有工作区；每个工作区的提示词在对应工作区的「提示词」页签中设置。', `<button class="btn primary" data-new-seg>${icon('plus', 15)} 新建片段</button>`)}${toolbar}${body}`;
      bindEditor();
    }

    function bindEditor() {
      const titleEl = page().querySelector('#prompt-title');
      const tagEl = page().querySelector('#prompt-tag');
      const contentEl = page().querySelector('#prompt-content');
      const enabledEl = page().querySelector('#prompt-enabled');
      if (titleEl) titleEl.addEventListener('input', () => { if (draft) { draft.title = titleEl.value; markDirty(); } });
      if (tagEl) tagEl.addEventListener('input', () => { if (draft) { draft.tag = tagEl.value; markDirty(); } });
      if (contentEl) contentEl.addEventListener('input', () => { if (draft) { draft.content = contentEl.value; markDirty(); } });
      if (enabledEl) enabledEl.addEventListener('change', () => {
        if (!draft) return;
        draft.enabled = enabledEl.checked;
        markDirty();
        const label = enabledEl.closest('.prompt-meta-row').querySelector('.field-label');
        if (label) label.textContent = draft.enabled ? '已启用，会注入到系统提示词' : '已禁用，不会发送给模型';
        const item = page().querySelector(`[data-seg="${CSS.escape(selectedId)}"]`);
        if (item) item.classList.toggle('is-off', !draft.enabled);
      });
    }

    async function savePrompt() {
      const seg = segments.find((s) => s.id === selectedId);
      if (!seg || !draft) return;
      setEditorError('');
      const btn = page().querySelector('[data-save-prompt]');
      if (btn) { btn.disabled = true; btn.textContent = '正在保存…'; }
      try {
        const updated = await api('/prompts/' + encodeURIComponent(seg.id), {
          method: 'PATCH',
          body: { title: draft.title.trim(), tag: draft.tag.trim(), content: draft.content, enabled: draft.enabled },
        });
        const idx = segments.findIndex((s) => s.id === seg.id);
        if (idx >= 0) segments[idx] = updated;
        syncDraft();
        dirty = false;
        toast('提示词已保存', 'success');
        render();
      } catch (err) {
        if (btn) { btn.disabled = false; btn.textContent = '保存更改'; }
        const msg = err.message || '保存失败';
        setEditorError(msg);
      }
    }

    async function previewPrompt() {
      let modal;
      modal = openModal({
        label: '组装预览',
        size: 'xl',
        html: `<div class="modal-head"><h2 class="modal-title">组装预览</h2><p class="modal-desc">当前范围内启用片段组装后的系统提示词。</p></div>
          <div class="modal-body" id="preview-body">${loadingHtml('正在组装…')}</div>
          <div class="modal-foot"><button type="button" class="btn ghost" data-act="close">关闭</button></div>`,
        onMount(m) {
          m.$('[data-act="close"]').addEventListener('click', () => m.close());
        },
      });
      const body = modal.$('#preview-body');
      try {
        const q = scopeParams();
        const res = await api('/prompts/preview?' + q.toString());
        if (!modal.overlay.isConnected) return;
        const errs = (res.errors || []).map((e) => `<div class="error-block" style="padding:10px 12px">${icon('alert', 16)}<div>${esc(e)}</div></div>`).join('');
        body.innerHTML = `<div class="preview-box">
            <div class="preview-head">
              <strong>${fmtNum(res.segments)} 个片段</strong>
              <span>${fmtBytes(res.bytes)}</span>
              <span>约 ${fmtNum(res.token_estimate)} tokens</span>
              <span style="margin-left:auto"><button class="btn ghost sm" data-copy-preview>${icon('copy', 13)} 复制全文</button></span>
            </div>
            <pre class="preview-text" style="max-height:52vh">${esc(res.text || '')}</pre>
          </div>
          ${errs}
          ${res.turn_context && res.turn_context.length ? `<div class="field"><span class="field-label">每轮附加上下文（AGENTS.md）</span>${res.turn_context.map((t) => `<pre class="code-block-sm" style="max-height:140px">${esc(t)}</pre>`).join('')}</div>` : ''}`;
        const copyBtn = body.querySelector('[data-copy-preview]');
        if (copyBtn) copyBtn.addEventListener('click', () => copyText(res.text || '', '已复制系统提示词'));
      } catch (err) {
        if (modal.overlay.isConnected) body.innerHTML = errorHtml(err);
      }
    }

    function openNewSegModal() {
      let modal;
      modal = openModal({
        label: '新建提示词片段',
        size: 'md',
        dismissable: false,
        html: `<form class="modal-form" id="new-seg-form">
          <div class="modal-head"><h2 class="modal-title">新建片段</h2><p class="modal-desc">${scope === 'project' ? '这个片段只作用于当前工作区。' : '这个片段作用于所有工作区。'}</p></div>
          <div class="modal-body">
            <div class="form-row">
              <label class="field"><span class="field-label">标题</span><input class="input" name="title" placeholder="例如 代码风格" required autocomplete="off"></label>
              <label class="field"><span class="field-label">标签</span><input class="input mono" name="tag" placeholder="留空或小写标签" autocomplete="off"></label>
            </div>
            <label class="field"><span class="field-label">内容</span><textarea class="textarea mono" name="content" rows="8" placeholder="片段内容，可使用 {{model}} 等变量"></textarea></label>
            <div class="login-error" id="new-seg-error" role="alert"></div>
          </div>
          <div class="modal-foot"><button type="button" class="btn ghost" data-act="cancel">取消</button><button type="submit" class="btn primary">创建片段</button></div>
        </form>`,
        onMount(m) {
          const form = m.$('#new-seg-form');
          const errEl = m.$('#new-seg-error');
          m.$('[data-act="cancel"]').addEventListener('click', () => m.close());
          form.addEventListener('submit', async (e) => {
            e.preventDefault();
            errEl.classList.remove('is-visible');
            const body = {
              scope,
              title: form.title.value.trim(),
              tag: form.tag.value.trim(),
              content: form.content.value,
            };
            if (scope === 'project') body.project_id = projectId;
            if (!body.title) { form.title.focus(); return; }
            m.setBusy(true);
            try {
              const created = await api('/prompts', { method: 'POST', body });
              m.close();
              toast('片段已创建', 'success');
              await loadSegments(created.id);
            } catch (err) {
              errEl.textContent = err.message || '创建失败';
              errEl.classList.add('is-visible');
              m.setBusy(false);
            }
          });
        },
      });
    }

    el.addEventListener('click', async (e) => {
      const scopeBtn = e.target.closest('[data-scope]');
      if (scopeBtn && !scopeBtn.disabled) {
        const next = scopeBtn.getAttribute('data-scope');
        if (next === scope) return;
        if (next === 'project' && !projects.length) { toast('还没有工作区，先新建一个会话。', 'info'); return; }
        if (dirty && !(await confirmDialog({ title: '放弃未保存的更改？', message: '切换范围会丢失当前片段尚未保存的修改。', confirmLabel: '放弃更改', danger: true }))) return;
        scope = next;
        if (scope === 'project' && !projectId && projects.length) projectId = projects[0].project ? projects[0].project.id : projects[0].id;
        selectedId = null; dirty = false;
        render();
        await loadSegments();
        return;
      }
      const newBtn = e.target.closest('[data-new-seg]');
      if (newBtn) { openNewSegModal(); return; }
      const previewBtn = e.target.closest('[data-preview-prompt]');
      if (previewBtn) { previewPrompt(); return; }
      const saveBtn = e.target.closest('[data-save-prompt]');
      if (saveBtn) { savePrompt(); return; }
      const delBtn = e.target.closest('[data-delete-prompt]');
      if (delBtn) {
        const seg = segments.find((s) => s.id === selectedId);
        if (!seg) return;
        const ok = await confirmDialog({ title: '删除这个片段？', message: `“${seg.title}”将从提示词中移除。`, confirmLabel: '删除片段', danger: true });
        if (!ok) return;
        try {
          await api('/prompts/' + encodeURIComponent(seg.id), { method: 'DELETE' });
          toast('片段已删除', 'success');
          selectedId = null; dirty = false;
          await loadSegments();
        } catch (err) {
          toast(err.message || '删除失败', 'error');
        }
        return;
      }
      const varBtn = e.target.closest('[data-var]');
      if (varBtn && !varBtn.disabled) {
        const contentEl = page().querySelector('#prompt-content');
        if (!contentEl || !draft) return;
        const text = varBtn.getAttribute('data-var');
        const start = contentEl.selectionStart || 0;
        const end = contentEl.selectionEnd || 0;
        const value = contentEl.value;
        contentEl.value = value.slice(0, start) + text + value.slice(end);
        contentEl.focus();
        contentEl.setSelectionRange(start + text.length, start + text.length);
        draft.content = contentEl.value;
        markDirty();
        return;
      }
      const moveBtn = e.target.closest('[data-move]');
      if (moveBtn) {
        e.stopPropagation();
        if (moveBtn.disabled) return;
        const item = moveBtn.closest('[data-seg]');
        const id = item.getAttribute('data-seg');
        const idx = segments.findIndex((s) => s.id === id);
        const dir = moveBtn.getAttribute('data-move') === 'up' ? -1 : 1;
        const target = idx + dir;
        if (idx < 0 || target < 0 || target >= segments.length) return;
        const ids = segments.map((s) => s.id);
        const tmp = ids[idx]; ids[idx] = ids[target]; ids[target] = tmp;
        try {
          await api('/prompts/reorder', { method: 'POST', body: Object.assign({ ids }, scope === 'project' ? { scope, project_id: projectId } : { scope }) });
          await loadSegments(selectedId);
        } catch (err) { toast(err.message || '调整顺序失败', 'error'); }
        return;
      }
      const segItem = e.target.closest('[data-seg]');
      if (segItem) {
        const id = segItem.getAttribute('data-seg');
        if (id === selectedId) return;
        if (dirty && !(await confirmDialog({ title: '放弃未保存的更改？', message: '切换片段会丢失尚未保存的修改。', confirmLabel: '放弃更改', danger: true }))) return;
        selectedId = id;
        dirty = false;
        syncDraft();
        render();
        return;
      }
      const inheritBtn = e.target.closest('[data-inherit-prompt]');
      if (inheritBtn) {
        try {
          await api('/prompts/inherit', { method: 'POST', body: { scope: 'project', project_id: projectId, replace: false } });
          toast('已从全局继承提示词', 'success');
          selectedId = null; dirty = false;
          await loadSegments();
        } catch (err) { toast(err.message || '继承失败', 'error'); }
        return;
      }
      const resetBtn = e.target.closest('[data-reset-prompt]');
      if (resetBtn) {
        const ok = await confirmDialog({ title: '恢复默认提示词？', message: scope === 'project' ? '当前工作区的提示词将恢复为默认片段。' : '全局提示词将恢复为内置默认片段，自定义片段会被删除。', confirmLabel: '恢复默认', danger: true });
        if (!ok) return;
        try {
          await api('/prompts/reset', { method: 'POST', body: Object.assign({ scope }, scope === 'project' ? { project_id: projectId } : {}) });
          toast('已恢复默认提示词', 'success');
          selectedId = null; dirty = false;
          await loadSegments();
        } catch (err) { toast(err.message || '恢复失败', 'error'); }
        return;
      }
      const moreBtn = e.target.closest('[data-prompt-more]');
      if (moreBtn) {
        openMenu(moreBtn, [
          { label: '用全局内容替换', icon: 'refresh', onClick: async () => {
            const ok = await confirmDialog({ title: '用全局内容替换工作区提示词？', message: '当前工作区的提示词片段会被清空，并复制一份全局片段。', confirmLabel: '替换', danger: true });
            if (!ok) return;
            try {
              await api('/prompts/inherit', { method: 'POST', body: { scope: 'project', project_id: projectId, replace: true } });
              toast('已替换为全局内容', 'success');
              selectedId = null; dirty = false;
              await loadSegments();
            } catch (err) { toast(err.message || '替换失败', 'error'); }
          } },
          { label: '清空工作区提示词', icon: 'trash', danger: true, onClick: async () => {
            const ok = await confirmDialog({ title: '清空工作区提示词？', message: '当前工作区将不再有自定义片段，全部使用全局片段。', confirmLabel: '清空', danger: true });
            if (!ok) return;
            try {
              await api('/prompts/clear', { method: 'POST', body: { scope: 'project', project_id: projectId } });
              toast('已清空工作区提示词', 'success');
              selectedId = null; dirty = false;
              await loadSegments();
            } catch (err) { toast(err.message || '清空失败', 'error'); }
          } },
        ], { align: 'right' });
      }
    });

    el.addEventListener('change', (e) => {
      if (e.target.id === 'prompt-project') {
        projectId = e.target.value;
        selectedId = null; dirty = false;
        loadSegments();
      }
    });
    el.addEventListener('keydown', (e) => {
      if ((e.key === 'Enter' || e.key === ' ') && e.target.classList && e.target.classList.contains('seg-item')) {
        e.preventDefault();
        e.target.click();
      }
    });

    await boot();
    return () => {
      disposed = true;
      delete el.__isDirty;
    };
  }

  // ---------- models & providers ----------
  async function mountModels(el, ctx) {
    let disposed = false;
    let seq = 0;
    let cfgView = null;
    let providers = [];
    let activeProvider = '';
    let activeModel = '';
    let selectedUid = null;
    let dirty = false;
    let expandedModel = null;
    let loading = true;
    let loadError = null;
    const page = () => el.querySelector('.page');

    function uid() { seq += 1; return 'p' + seq; }
    function providerByUid(u) { return providers.find((p) => p._uid === u); }
    function selected() { return providerByUid(selectedUid); }
    function providerById(id) { return providers.find((p) => p.id === id); }

    function fromConfig(modelCfg) {
      const out = [];
      const map = modelCfg.providers || {};
      Object.keys(map).forEach((id) => {
        const p = map[id];
        out.push({
          _uid: uid(), id, isNew: false, name: p.name || '', base_url: p.base_url || '',
          has_key: !!p.has_key, keyInput: '', clearKey: false,
          models: Array.isArray(p.models) ? p.models.slice() : [],
          model_params: JSON.parse(JSON.stringify(p.model_params || {})),
          catalog: null, catalogLoading: false, catalogError: null,
        });
      });
      return out;
    }

    function resetFromConfig(view) {
      cfgView = view;
      const m = view.config.model;
      providers = fromConfig(m);
      activeProvider = m.provider || '';
      activeModel = m.model || '';
      if (!providers.some((p) => p.id === activeProvider) && providers.length) {
        activeProvider = providers[0].id;
        activeModel = providers[0].models[0] || '';
      }
      if (selectedUid && !providerByUid(selectedUid)) selectedUid = null;
      if (!selectedUid && providers.length) selectedUid = providers[0]._uid;
      dirty = false;
      expandedModel = null;
    }

    function markDirty() {
      dirty = true;
      const badge = page() && page().querySelector('#models-dirty');
      if (badge) badge.style.display = 'inline-flex';
      const btn = page() && page().querySelector('[data-save-models]');
      if (btn) btn.disabled = false;
    }

    async function boot() {
      el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载模型配置…')}</div></div>`;
      try {
        const view = await api('/config');
        if (disposed) return;
        resetFromConfig(view);
        loading = false;
        renderAll();
      } catch (err) {
        if (disposed) return;
        loading = false;
        loadError = err;
        renderAll();
      }
    }

    function leftHtml() {
      const items = providers.map((p) => {
        const isActive = p.id === activeProvider;
        const sel = p._uid === selectedUid;
        return `<button type="button" class="provider-item ${sel ? 'is-selected' : ''}" data-pick-provider="${esc(p._uid)}">
          <div class="provider-name">${esc(p.name || p.id || '未命名提供方')}
            ${isActive ? '<span class="badge pine">当前</span>' : ''}
            ${p.isNew ? '<span class="badge brass">新建</span>' : ''}
          </div>
          <div class="provider-url">${esc(p.id || '设置 ID')} · ${esc(p.base_url || '未填写地址')}</div>
          <div class="row-sub">${p.models.length} 个模型${p.has_key ? ' · 已保存密钥' : ''}</div>
        </button>`;
      }).join('');
      return `<div class="provider-list">${items}
        <button class="btn ghost sm" data-add-provider style="margin-top:8px;align-self:flex-start">${icon('plus', 14)} 添加提供方</button>
      </div>`;
    }

    function paramsHtml(p, model) {
      const pr = p.model_params[model] || {};
      const effort = pr.reasoning_effort == null ? '__inherit__' : pr.reasoning_effort;
      const tri = (v) => v == null ? '__inherit__' : (v ? 'true' : 'false');
      return `<div class="param-grid" style="margin:2px 0 10px;padding:12px;border:1px dashed var(--line-strong);border-radius:9px;background:#f8fbf9">
        <label class="field"><span class="field-label">推理强度</span>
          <select class="select" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="reasoning_effort">
            <option value="__inherit__" ${effort === '__inherit__' ? 'selected' : ''}>继承全局设置</option>
            <option value="" ${effort === '' ? 'selected' : ''}>不发送推理强度</option>
            <option value="low" ${effort === 'low' ? 'selected' : ''}>低</option>
            <option value="medium" ${effort === 'medium' ? 'selected' : ''}>中</option>
            <option value="high" ${effort === 'high' ? 'selected' : ''}>高</option>
          </select>
        </label>
        <label class="field"><span class="field-label">上下文窗口（tokens）</span>
          <input class="input mono" type="number" min="1" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="context_window" value="${pr.context_window == null ? '' : esc(String(pr.context_window))}" placeholder="继承 ${esc(String(cfgView.config.context.window))}">
        </label>
        <label class="field"><span class="field-label">最大输出（tokens）</span>
          <input class="input mono" type="number" min="1" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="max_output_tokens" value="${pr.max_output_tokens == null ? '' : esc(String(pr.max_output_tokens))}" placeholder="继承 ${esc(String(cfgView.config.model.max_output_tokens))}">
        </label>
        <label class="field"><span class="field-label">温度</span>
          <input class="input mono" type="number" step="0.1" min="0" max="2" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="temperature" value="${pr.temperature == null ? '' : esc(cfgNum(pr.temperature))}" placeholder="继承 ${esc(cfgNum(cfgView.config.model.temperature))}">
        </label>
        <label class="field"><span class="field-label">支持推理</span>
          <select class="select" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="supports_reasoning">
            <option value="__inherit__" ${tri(pr.supports_reasoning) === '__inherit__' ? 'selected' : ''}>未设置</option>
            <option value="true" ${tri(pr.supports_reasoning) === 'true' ? 'selected' : ''}>支持</option>
            <option value="false" ${tri(pr.supports_reasoning) === 'false' ? 'selected' : ''}>不支持</option>
          </select>
        </label>
        <label class="field"><span class="field-label">图片输入</span>
          <select class="select" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="image_input">
            <option value="__inherit__" ${tri(pr.image_input) === '__inherit__' ? 'selected' : ''}>未设置</option>
            <option value="true" ${tri(pr.image_input) === 'true' ? 'selected' : ''}>支持</option>
            <option value="false" ${tri(pr.image_input) === 'false' ? 'selected' : ''}>不支持</option>
          </select>
        </label>
        <label class="field"><span class="field-label">输入价格（USD / 百万 tokens）</span>
          <input class="input mono" type="number" step="0.01" min="0" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="input_price" value="${pr.input_price == null ? '' : esc(String(pr.input_price))}" placeholder="未设置">
        </label>
        <label class="field"><span class="field-label">输出价格（USD / 百万 tokens）</span>
          <input class="input mono" type="number" step="0.01" min="0" data-param data-uid="${esc(p._uid)}" data-model="${esc(model)}" data-field="output_price" value="${pr.output_price == null ? '' : esc(String(pr.output_price))}" placeholder="未设置">
        </label>
      </div>`;
    }

    function editorHtml() {
      const p = selected();
      if (!p) {
        const legacy = cfgView.config.model;
        return `<section class="panel"><div class="panel-body">${emptyHtml('cpu', '还没有模型提供方', '添加一个 OpenAI 兼容的提供方，填入地址、密钥和模型名，EMA 就可以开始工作。', `<button class="btn primary" data-add-provider>${icon('plus', 15)} 添加提供方</button>`)}
          ${legacy.base_url && legacy.model ? `<div class="tool-policy" style="margin:0 18px 18px">${icon('info', 15)}<div>检测到旧版单连接配置：<code>${esc(legacy.model)}</code>（${esc(legacy.base_url)}）。<button class="btn ghost sm" data-import-legacy style="margin-left:8px">基于旧版配置创建提供方</button></div></div>` : ''}
        </div></section>`;
      }
      const keyState = p.clearKey
        ? `<span class="badge red">保存后将清除密钥</span><button type="button" class="btn subtle sm" data-undo-clear-key>撤销</button>`
        : (p.has_key ? `<span class="badge pine">已保存密钥</span><button type="button" class="btn subtle sm" data-clear-key>清除密钥</button>` : `<span class="badge">尚未保存密钥</span>`);
      const modelRows = p.models.map((model) => {
        const isActive = p.id === activeProvider && model === activeModel;
        const open = expandedModel === p._uid + '::' + model;
        return `<div class="model-option-row ${isActive ? 'is-active' : ''}" style="flex-wrap:wrap">
          <span class="mname" title="${esc(model)}">${esc(model)}</span>
          ${isActive ? '<span class="badge pine">当前模型</span>' : `<button type="button" class="btn ghost sm" data-set-active-model="${esc(model)}" data-uid="${esc(p._uid)}">设为当前</button>`}
          <button type="button" class="icon-btn sm" data-toggle-params="${esc(model)}" data-uid="${esc(p._uid)}" title="模型参数" aria-label="模型参数">${icon('sliders', 15)}</button>
          <button type="button" class="icon-btn sm" data-remove-model="${esc(model)}" data-uid="${esc(p._uid)}" title="移除模型" aria-label="移除模型">${icon('x', 15)}</button>
          ${open ? `<div style="flex-basis:100%">${paramsHtml(p, model)}</div>` : ''}
        </div>`;
      }).join('');
      const catalog = p.catalog ? `<div class="field" style="margin-top:8px">
          <span class="field-label">上游返回的模型（点击添加）</span>
          <div class="catalog-list">${p.catalog.map((m) => {
            const added = p.models.includes(m);
            return `<button type="button" class="catalog-chip ${added ? 'is-added' : ''}" data-add-catalog="${esc(m)}" data-uid="${esc(p._uid)}" ${added ? 'disabled' : ''}>${added ? icon('check', 11) + ' ' : ''}${esc(m)}</button>`;
          }).join('')}</div>
        </div>` : '';
      return `<section class="panel"><div class="panel-body prompt-editor">
        <div class="prompt-editor-head">
          <div><h2>${esc(p.name || '未命名提供方')}</h2>
            <div class="row-sub">${p.isNew ? '尚未保存的新提供方' : `提供方 ID：${esc(p.id)}`}${p.has_key ? ' · 已保存 API Key' : ''}</div></div>
          <div class="row-actions">
            ${!p.isNew && providers.length > 1 ? `<button type="button" class="btn ghost sm" data-delete-provider="${esc(p._uid)}">${icon('trash', 14)} 删除</button>` : ''}
          </div>
        </div>
        <div class="form-row">
          <label class="field"><span class="field-label">提供方 ID</span>
            <input class="input mono" id="prov-id" value="${esc(p.id)}" ${p.isNew ? '' : 'disabled'} placeholder="小写字母、数字、- 或 _" autocomplete="off">
            <span class="field-hint">${p.isNew ? '保存后仍可修改，用于引用该提供方。' : '已保存的提供方 ID 不能修改。'}</span>
          </label>
          <label class="field"><span class="field-label">显示名称</span>
            <input class="input" id="prov-name" value="${esc(p.name)}" placeholder="例如 OpenAI" autocomplete="off">
          </label>
        </div>
        <label class="field"><span class="field-label">接口地址（Base URL）</span>
          <input class="input mono" id="prov-url" value="${esc(p.base_url)}" placeholder="https://api.openai.com/v1" autocomplete="off">
          <span class="field-hint">需要是 http(s) 地址；模型列表会请求该地址下的 <code>/models</code>。</span>
        </label>
        <div class="field">
          <span class="field-label">API Key</span>
          <div class="setting-control" style="width:100%">
            <input class="input mono" id="prov-key" type="password" value="${esc(p.keyInput)}" placeholder="${p.has_key && !p.clearKey ? '留空保持不变' : '填写 API Key'}" autocomplete="new-password" style="flex:1 1 auto;width:auto">
            <button type="button" class="btn ghost sm" data-toggle-key>${icon('eye', 14)} 显示</button>
          </div>
          <div class="prompt-meta-row">${keyState}</div>
        </div>
        <div class="field">
          <span class="field-label">模型列表</span>
          <div style="display:flex;gap:8px;flex-wrap:wrap">
            <input class="input mono" id="model-add-input" placeholder="输入模型名，例如 gpt-4.1-mini" autocomplete="off" style="flex:1 1 220px">
            <button type="button" class="btn ghost" data-add-model-btn>${icon('plus', 14)} 添加模型</button>
            <button type="button" class="btn ghost" data-fetch-catalog ${p.catalogLoading ? 'disabled' : ''}>${p.catalogLoading ? '<span class="spinner" style="width:13px;height:13px"></span> 正在拉取…' : icon('download', 14) + ' 拉取模型列表'}</button>
          </div>
          ${p.catalogError ? `<div class="login-error is-visible" role="alert">${esc(p.catalogError)}</div>` : ''}
          ${catalog}
          <div style="display:flex;flex-direction:column;gap:6px;margin-top:6px">
            ${modelRows || `<div class="row-sub" style="padding:6px 2px">还没有模型。可以手动输入，或拉取上游模型列表后点选。</div>`}
          </div>
          <span class="field-hint">当前生效的模型用于新会话的默认选择；每个会话也可以在输入框旁临时切换。</span>
        </div>
      </div></section>`;
    }

    function renderAll() {
      if (!page()) return;
      if (loading) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载模型配置…')}</div></div>`;
        return;
      }
      if (loadError) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(loadError)}</div></div>`;
        const b = el.querySelector('[data-retry]');
        if (b) b.addEventListener('click', boot);
        return;
      }
      const ap = providerById(activeProvider);
      const activeLabel = ap && activeModel ? `${ap.name || ap.id} / ${activeModel}` : '未设置';
      page().innerHTML = `
        ${headHtml('模型', '管理上游提供方、模型目录与每个模型的生成参数。所有提供方共用一份全局配置。',
          `<span class="badge brass" id="models-dirty" style="display:${dirty ? 'inline-flex' : 'none'}">有未保存更改</span><button class="btn primary" data-save-models ${dirty ? '' : 'disabled'}>保存更改</button>`)}
        <div class="page-toolbar" style="margin-top:-12px">
          <span class="badge">当前生效</span>
          <span class="badge mono">${esc(activeLabel)}</span>
          <span class="spacer"></span>
          <span class="panel-note" style="color:var(--ink-3);font-size:12px">上下文窗口、压缩阈值等全局参数在「设置」中调整</span>
        </div>
        ${providers.length
          ? `<div class="provider-layout"><div>${leftHtml()}</div><div id="provider-panel">${editorHtml()}</div></div>`
          : `<div id="provider-panel">${editorHtml()}</div>`}
        <div class="login-error" id="models-error" role="alert" style="margin-top:14px"></div>`;
    }

    function renderRight() {
      const panel = page() && page().querySelector('#provider-panel');
      if (panel) panel.innerHTML = editorHtml();
      const left = page() && page().querySelector('.provider-layout > div');
      if (left) left.innerHTML = leftHtml();
    }

    function setError(msg) {
      const box = page() && page().querySelector('#models-error');
      if (!box) return;
      if (!msg) { box.classList.remove('is-visible'); box.textContent = ''; return; }
      box.textContent = msg;
      box.classList.add('is-visible');
      box.scrollIntoView({ block: 'nearest' });
    }

    function addModel(name, focusInput) {
      const p = selected();
      if (!p) return;
      const m = String(name || '').trim();
      if (!m) return;
      if (p.models.includes(m)) { toast('这个模型已经在列表中', 'info'); return; }
      p.models.push(m);
      markDirty();
      if (!activeProvider) { activeProvider = p.id; activeModel = m; }
      else if (activeProvider === p.id && !p.models.includes(activeModel)) { activeModel = m; }
      renderAll();
      if (focusInput) {
        const input = page().querySelector('#model-add-input');
        if (input) input.focus();
      }
    }

    function healActive() {
      if (!providers.length) return;
      let ap = providerById(activeProvider);
      if (!ap) { ap = providers[0]; activeProvider = ap.id; activeModel = ''; }
      if (!ap.models.includes(activeModel)) {
        activeModel = ap.models[0] || '';
      }
    }

    async function saveAll() {
      setError('');
      if (!providers.length) { setError('至少需要一个模型提供方。'); return; }
      const seen = {};
      for (const p of providers) {
        const id = p.id.trim();
        if (!/^[A-Za-z0-9_-]{1,64}$/.test(id)) { setError(`提供方 ID “${id || '（空）'}” 无效：只能使用字母、数字、下划线和连字符，最长 64 个字符。`); return; }
        if (seen[id]) { setError(`提供方 ID “${id}” 重复，请改成唯一的值。`); return; }
        seen[id] = true;
        if (!p.name.trim()) { setError(`请填写提供方 ${id} 的显示名称。`); return; }
        if (!/^https?:\/\/\S+/.test(p.base_url.trim())) { setError(`提供方 ${id} 的接口地址需要以 http:// 或 https:// 开头。`); return; }
        if (!p.models.length) { setError(`提供方 ${id} 至少需要一个模型。`); return; }
      }
      // active selection must refer to a saved provider/model
      healActive();
      if (!providerById(activeProvider) || !activeModel) {
        setError('请至少为一个提供方添加模型，并设为当前模型。');
        return;
      }
      const out = {};
      providers.forEach((p) => {
        const id = p.id.trim();
        const item = {
          name: p.name.trim(),
          base_url: p.base_url.trim(),
          models: p.models.slice(),
          model_params: p.model_params || {},
        };
        if (p.isNew) {
          item.api_key = p.keyInput || '';
        } else if (p.clearKey) {
          item.api_key = '';
        } else if (p.keyInput && p.keyInput.trim()) {
          item.api_key = p.keyInput.trim();
        }
        out[id] = item;
      });
      const btn = page().querySelector('[data-save-models]');
      if (btn) { btn.disabled = true; btn.textContent = '正在保存…'; }
      try {
        const view = await api('/model/providers', { method: 'PUT', body: { providers: out, active_provider: activeProvider, active_model: activeModel } });
        if (disposed) return;
        toast('模型配置已保存', 'success');
        resetFromConfig(view);
        renderAll();
        if (E.app && E.app.onConfigChanged) E.app.onConfigChanged();
      } catch (err) {
        if (btn) { btn.disabled = false; btn.textContent = '保存更改'; }
        setError(err.message || '保存失败');
      }
    }

    async function fetchCatalog(p) {
      if (!/^https?:\/\/\S+/.test(p.base_url.trim())) { p.catalogError = '先填写有效的接口地址，再拉取模型列表。'; renderRight(); return; }
      p.catalogLoading = true;
      p.catalogError = null;
      renderRight();
      try {
        const body = { base_url: p.base_url.trim() };
        if (p.keyInput && p.keyInput.trim()) body.api_key = p.keyInput.trim();
        if (!p.isNew) body.provider_id = p.id;
        const res = await api('/model/models', { method: 'POST', body });
        if (disposed) return;
        p.catalogLoading = false;
        p.catalog = Array.isArray(res.models) ? res.models : [];
        if (!p.catalog.length) p.catalogError = '上游没有返回模型。';
        renderRight();
      } catch (err) {
        if (disposed) return;
        p.catalogLoading = false;
        p.catalogError = err.code === 'EMA_NET_CONFIG' ? `网络配置错误：${err.message}` : (err.message || '拉取模型列表失败');
        renderRight();
      }
    }

    function addProvider(init) {
      const p = Object.assign({
        _uid: uid(), id: 'provider-' + (providers.length + 1), isNew: true, name: '', base_url: '',
        has_key: false, keyInput: '', clearKey: false, models: [], model_params: {}, catalog: null, catalogLoading: false, catalogError: null,
      }, init || {});
      // make id unique
      let base = p.id, n = 2;
      while (providers.some((x) => x.id === p.id)) { p.id = base + '-' + n; n += 1; }
      providers.push(p);
      selectedUid = p._uid;
      expandedModel = null;
      markDirty();
      renderAll();
      const nameInput = page().querySelector('#prov-name');
      if (nameInput) nameInput.focus();
    }

    el.addEventListener('click', async (e) => {
      const pick = e.target.closest('[data-pick-provider]');
      if (pick) {
        selectedUid = pick.getAttribute('data-pick-provider');
        expandedModel = null;
        renderRight();
        page().querySelectorAll('.provider-item').forEach((b) => b.classList.toggle('is-selected', b === pick));
        return;
      }
      const addBtn = e.target.closest('[data-add-provider]');
      if (addBtn) { addProvider(); return; }
      const importLegacy = e.target.closest('[data-import-legacy]');
      if (importLegacy) {
        const m = cfgView.config.model;
        addProvider({ id: 'openai', name: 'OpenAI', base_url: m.base_url || '', models: m.model ? [m.model] : [] });
        toast('已基于旧版配置创建提供方，请填写 API Key 后保存', 'info');
        return;
      }
      const saveBtn = e.target.closest('[data-save-models]');
      if (saveBtn) { saveAll(); return; }
      const delProv = e.target.closest('[data-delete-provider]');
      if (delProv) {
        const p = providerByUid(delProv.getAttribute('data-delete-provider'));
        if (!p) return;
        const ok = await confirmDialog({ title: '删除这个提供方？', message: `“${p.name || p.id}”及其模型参数会从配置中移除。`, confirmLabel: '删除提供方', danger: true });
        if (!ok) return;
        providers = providers.filter((x) => x !== p);
        if (activeProvider === p.id) {
          activeProvider = providers[0] ? providers[0].id : '';
          activeModel = providers[0] ? (providers[0].models[0] || '') : '';
        }
        selectedUid = providers[0] ? providers[0]._uid : null;
        expandedModel = null;
        markDirty();
        renderAll();
        return;
      }
      const toggleKey = e.target.closest('[data-toggle-key]');
      if (toggleKey) {
        const input = page().querySelector('#prov-key');
        if (input) {
          input.type = input.type === 'password' ? 'text' : 'password';
          toggleKey.innerHTML = input.type === 'password' ? icon('eye', 14) + ' 显示' : icon('eyeOff', 14) + ' 隐藏';
        }
        return;
      }
      const clearKey = e.target.closest('[data-clear-key]');
      if (clearKey) {
        const p = selected();
        if (!p) return;
        p.clearKey = true; p.keyInput = '';
        markDirty(); renderRight();
        return;
      }
      const undoClear = e.target.closest('[data-undo-clear-key]');
      if (undoClear) {
        const p = selected();
        if (!p) return;
        p.clearKey = false;
        renderRight();
        return;
      }
      const addModelBtn = e.target.closest('[data-add-model-btn]');
      if (addModelBtn) {
        const input = page().querySelector('#model-add-input');
        if (input) addModel(input.value, true);
        return;
      }
      const fetchBtn = e.target.closest('[data-fetch-catalog]');
      if (fetchBtn) {
        const p = selected();
        if (p) fetchCatalog(p);
        return;
      }
      const addCat = e.target.closest('[data-add-catalog]');
      if (addCat) {
        addModel(addCat.getAttribute('data-add-catalog'), false);
        return;
      }
      const setActive = e.target.closest('[data-set-active-model]');
      if (setActive) {
        const p = providerByUid(setActive.getAttribute('data-uid'));
        if (!p) return;
        activeProvider = p.id;
        activeModel = setActive.getAttribute('data-set-active-model');
        markDirty();
        renderAll();
        return;
      }
      const toggleParams = e.target.closest('[data-toggle-params]');
      if (toggleParams) {
        const key = toggleParams.getAttribute('data-uid') + '::' + toggleParams.getAttribute('data-toggle-params');
        expandedModel = expandedModel === key ? null : key;
        renderRight();
        return;
      }
      const removeModel = e.target.closest('[data-remove-model]');
      if (removeModel) {
        const p = providerByUid(removeModel.getAttribute('data-uid'));
        const m = removeModel.getAttribute('data-remove-model');
        if (!p) return;
        p.models = p.models.filter((x) => x !== m);
        if (p.model_params) delete p.model_params[m];
        if (activeProvider === p.id && activeModel === m) activeModel = p.models[0] || '';
        markDirty();
        renderAll();
        return;
      }
    });

    el.addEventListener('input', (e) => {
      const t = e.target;
      const p = selected();
      if (t.id === 'prov-id' && p) {
        const prev = p.id;
        p.id = t.value.trim();
        if (activeProvider === prev) activeProvider = p.id;
        markDirty();
        return;
      }
      if (t.id === 'prov-name' && p) { p.name = t.value; markDirty(); return; }
      if (t.id === 'prov-url' && p) { p.base_url = t.value; markDirty(); return; }
      if (t.id === 'prov-key' && p) { p.keyInput = t.value; if (p.clearKey && t.value) p.clearKey = false; markDirty(); return; }
      if (t.matches && t.matches('[data-param]')) {
        const pp = providerByUid(t.getAttribute('data-uid'));
        const model = t.getAttribute('data-model');
        const field = t.getAttribute('data-field');
        if (!pp) return;
        pp.model_params[model] = pp.model_params[model] || {};
        const pr = pp.model_params[model];
        if (field === 'reasoning_effort') {
          if (t.value === '__inherit__') delete pr.reasoning_effort; else pr.reasoning_effort = t.value;
        } else if (field === 'supports_reasoning' || field === 'image_input') {
          if (t.value === '__inherit__') delete pr[field]; else pr[field] = t.value === 'true';
        } else {
          if (t.value.trim() === '') delete pr[field];
          else {
            const n = Number(t.value);
            if (Number.isFinite(n)) pr[field] = field === 'max_output_tokens' || field === 'context_window' ? Math.round(n) : n;
          }
        }
        if (!Object.keys(pr).length) delete pp.model_params[model];
        markDirty();
      }
    });
    el.addEventListener('change', (e) => {
      const t = e.target;
      if (t.matches && t.matches('select[data-param]')) {
        const pp = providerByUid(t.getAttribute('data-uid'));
        const model = t.getAttribute('data-model');
        const field = t.getAttribute('data-field');
        if (!pp) return;
        pp.model_params[model] = pp.model_params[model] || {};
        const pr = pp.model_params[model];
        if (field === 'reasoning_effort') {
          if (t.value === '__inherit__') delete pr.reasoning_effort; else pr.reasoning_effort = t.value;
        } else {
          if (t.value === '__inherit__') delete pr[field]; else pr[field] = t.value === 'true';
        }
        if (!Object.keys(pr).length) delete pp.model_params[model];
        markDirty();
      }
    });
    el.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && e.target.id === 'model-add-input') {
        e.preventDefault();
        addModel(e.target.value, true);
      }
    });

    await boot();
    return () => { disposed = true; };
  }

  // ---------- skills ----------
  async function mountSkills(el, ctx) {
    let disposed = false;
    let skills = [];
    let selectedId = null;
    let draft = null;
    let isNew = false;
    let dirty = false;
    let loading = true;
    let loadError = null;
    const page = () => el.querySelector('.page');

    function current() { return skills.find((s) => s.id === selectedId); }
    function syncDraft() {
      const s = current();
      if (s) {
        draft = {
          name: s.name || '', description: s.description || '', role: s.role || '',
          workflow: s.workflow || '', steps: (s.steps || []).join('\n'), prompt: s.prompt || '',
          enabled: s.enabled !== false,
        };
      } else if (isNew) {
        draft = { name: '', description: '', role: '', workflow: '', steps: '', prompt: '', enabled: true };
      } else {
        draft = null;
      }
    }
    function markDirty() {
      dirty = true;
      const b = page() && page().querySelector('#skills-dirty');
      if (b) b.style.display = 'inline-flex';
      const btn = page() && page().querySelector('[data-save-skill]');
      if (btn) btn.disabled = false;
    }
    function setError(msg) {
      const box = page() && page().querySelector('#skill-error');
      if (!box) return;
      if (!msg) { box.classList.remove('is-visible'); box.textContent = ''; return; }
      box.textContent = msg;
      box.classList.add('is-visible');
    }

    async function boot() {
      el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载技能…')}</div></div>`;
      try {
        const res = await api('/skills');
        skills = Array.isArray(res) ? res : [];
        loading = false;
      } catch (err) {
        loading = false; loadError = err;
        renderAll(); return;
      }
      if (disposed) return;
      if (selectedId && !current()) selectedId = null;
      if (!selectedId && skills.length) selectedId = skills[0].id;
      syncDraft(); dirty = false; isNew = false;
      renderAll();
    }

    function listHtml() {
      const items = skills.map((s) => `<button type="button" class="skill-item ${s.id === selectedId ? 'is-selected' : ''} ${s.enabled ? '' : 'is-off'}" data-pick-skill="${esc(s.id)}">
          <div class="skill-item-top"><span class="skill-item-name">${esc(s.name)}</span>${s.enabled ? '' : '<span class="badge">已禁用</span>'}</div>
          <div class="skill-item-desc">${esc(s.description || s.prompt || '没有说明')}</div>
          ${s.scripts && s.scripts.length ? `<div class="row-sub">${s.scripts.length} 个脚本</div>` : ''}
        </button>`).join('');
      return `<div class="skill-list">${items}
        <button type="button" class="btn ghost sm" data-new-skill style="margin-top:8px;align-self:flex-start">${icon('plus', 14)} 新建技能</button>
      </div>`;
    }

    function editorHtml() {
      if (!draft) {
        return `<section class="panel"><div class="panel-body">${emptyHtml('spark', '还没有技能', '技能把一段可复用的工作方法保存下来：角色、流程、步骤和提示词，会话中按需启用。', `<button class="btn primary" data-new-skill>${icon('plus', 15)} 新建技能</button>`)}</div></section>`;
      }
      const s = current();
      const scripts = s && s.scripts && s.scripts.length ? `<div class="field"><span class="field-label">附带脚本</span>
        <div class="catalog-list">${s.scripts.map((sc, i) => `<button type="button" class="catalog-chip" data-copy-script="${i}" title="复制脚本内容"><code>${esc(sc.name)}</code> ${icon('copy', 11)}</button>`).join('')}</div>
        <span class="field-hint">脚本由技能包提取，会话中需要时可以让 EMA 执行或写入工作区。</span>
        ${s.source ? `<span class="field-hint">来源：<code>${esc(s.source)}</code></span>` : ''}
      </div>` : '';
      return `<section class="panel"><div class="panel-body prompt-editor">
        <div class="prompt-editor-head">
          <div><h2>${isNew ? '新建技能' : esc(s ? s.name : '技能')}</h2>
            <div class="row-sub">${isNew ? '保存后即可在会话中调用' : `更新于 ${esc(fmtRelative(s.updated_at))}`}</div></div>
          <div class="row-actions">
            ${isNew ? '' : `<button type="button" class="btn ghost sm" data-delete-skill>${icon('trash', 14)} 删除</button>`}
            <button type="button" class="btn primary sm" data-save-skill ${dirty ? '' : 'disabled'}>${isNew ? '创建技能' : '保存更改'}</button>
          </div>
        </div>
        <div class="login-error" id="skill-error" role="alert"></div>
        <label class="field"><span class="field-label">名称</span>
          <input class="input" id="skill-name" value="${esc(draft.name)}" placeholder="例如 代码审查" autocomplete="off">
        </label>
        <label class="field"><span class="field-label">说明</span>
          <input class="input" id="skill-desc" value="${esc(draft.description)}" placeholder="一句话说明这个技能解决什么问题" autocomplete="off">
        </label>
        <div class="prompt-meta-row">
          <label class="switch"><input type="checkbox" id="skill-enabled" ${draft.enabled ? 'checked' : ''}><span class="switch-track"></span></label>
          <span class="field-label">${draft.enabled ? '已启用，可在会话中调用' : '已禁用，不会出现在技能列表中'}</span>
        </div>
        <div class="form-row">
          <label class="field"><span class="field-label">角色</span>
            <textarea class="textarea" id="skill-role" rows="3" placeholder="这个技能扮演什么角色">${esc(draft.role)}</textarea>
          </label>
          <label class="field"><span class="field-label">流程</span>
            <textarea class="textarea" id="skill-workflow" rows="3" placeholder="总体工作流程">${esc(draft.workflow)}</textarea>
          </label>
        </div>
        <label class="field"><span class="field-label">步骤（每行一步）</span>
          <textarea class="textarea mono" id="skill-steps" rows="5" placeholder="阅读相关文件&#10;定位问题&#10;给出修改并验证">${esc(draft.steps)}</textarea>
        </label>
        <label class="field"><span class="field-label">提示词正文</span>
          <textarea class="textarea mono prompt-content-area" id="skill-prompt" rows="10" placeholder="发送给模型的完整指令">${esc(draft.prompt)}</textarea>
        </label>
        ${scripts}
      </div></section>`;
    }

    function renderAll() {
      if (!page()) return;
      if (loading) { el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载技能…')}</div></div>`; return; }
      if (loadError) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(loadError)}</div></div>`;
        const b = el.querySelector('[data-retry]'); if (b) b.addEventListener('click', boot);
        return;
      }
      page().innerHTML = `${headHtml('技能', '把一套可靠的工作方法保存为技能：角色、流程、步骤和提示词正文，随取随用。',
        `<span class="badge brass" id="skills-dirty" style="display:${dirty ? 'inline-flex' : 'none'}">有未保存更改</span><button class="btn primary" data-new-skill>${icon('plus', 15)} 新建技能</button>`)}
        ${skills.length || isNew ? `<div class="skill-layout"><div>${listHtml()}</div><div id="skill-panel">${editorHtml()}</div></div>` : `<div id="skill-panel">${editorHtml()}</div>`}`;
    }

    function renderRight() {
      const panel = page() && page().querySelector('#skill-panel');
      if (panel) panel.innerHTML = editorHtml();
      const list = page() && page().querySelector('.skill-layout > div');
      if (list) list.innerHTML = listHtml();
    }

    async function saveSkill() {
      if (!draft) return;
      setError('');
      if (!draft.name.trim()) { setError('请填写技能名称。'); return; }
      const body = {
        name: draft.name.trim(), description: draft.description.trim(), role: draft.role,
        workflow: draft.workflow, steps: splitLines(draft.steps), prompt: draft.prompt,
        enabled: draft.enabled,
      };
      const btn = page().querySelector('[data-save-skill]');
      if (btn) { btn.disabled = true; btn.textContent = '正在保存…'; }
      try {
        const wasNew = isNew;
        let saved;
        if (wasNew) saved = await api('/skills', { method: 'POST', body });
        else saved = await api('/skills/' + encodeURIComponent(selectedId), { method: 'PATCH', body });
        if (disposed) return;
        if (wasNew) {
          skills.push(saved);
          selectedId = saved.id;
          isNew = false;
        } else {
          const idx = skills.findIndex((x) => x.id === selectedId);
          if (idx >= 0) skills[idx] = saved;
        }
        syncDraft(); dirty = false;
        toast(wasNew ? '技能已创建' : '技能已保存', 'success');
        renderAll();
      } catch (err) {
        if (btn) { btn.disabled = false; btn.textContent = isNew ? '创建技能' : '保存更改'; }
        setError(err.message || '保存失败');
      }
    }

    el.addEventListener('click', async (e) => {
      const pick = e.target.closest('[data-pick-skill]');
      if (pick) {
        const id = pick.getAttribute('data-pick-skill');
        if (id === selectedId && !isNew) return;
        if (dirty && !(await confirmDialog({ title: '放弃未保存的更改？', message: '切换技能会丢失当前尚未保存的修改。', confirmLabel: '放弃更改', danger: true }))) return;
        isNew = false; selectedId = id; dirty = false; syncDraft(); renderAll();
        return;
      }
      if (e.target.closest('[data-new-skill]')) {
        if (dirty && !(await confirmDialog({ title: '放弃未保存的更改？', message: '新建技能会丢弃当前尚未保存的修改。', confirmLabel: '放弃更改', danger: true }))) return;
        isNew = true; selectedId = null; dirty = false; syncDraft(); renderAll();
        const n = page().querySelector('#skill-name'); if (n) n.focus();
        return;
      }
      if (e.target.closest('[data-save-skill]')) { saveSkill(); return; }
      if (e.target.closest('[data-delete-skill]')) {
        const s = current(); if (!s) return;
        const ok = await confirmDialog({ title: '删除这个技能？', message: `“${s.name}”会从技能库中永久删除。`, confirmLabel: '删除技能', danger: true });
        if (!ok) return;
        try {
          await api('/skills/' + encodeURIComponent(s.id), { method: 'DELETE' });
          toast('技能已删除', 'success');
          skills = skills.filter((x) => x.id !== s.id);
          selectedId = skills[0] ? skills[0].id : null;
          dirty = false; syncDraft(); renderAll();
        } catch (err) { toast(err.message || '删除失败', 'error'); }
        return;
      }
      const copyScript = e.target.closest('[data-copy-script]');
      if (copyScript) {
        const s = current(); const i = Number(copyScript.getAttribute('data-copy-script'));
        if (s && s.scripts && s.scripts[i]) copyText(s.scripts[i].content, `已复制 ${s.scripts[i].name}`);
      }
    });

    el.addEventListener('input', (e) => {
      const t = e.target; if (!draft) return;
      const map = { 'skill-name': 'name', 'skill-desc': 'description', 'skill-role': 'role', 'skill-workflow': 'workflow', 'skill-steps': 'steps', 'skill-prompt': 'prompt' };
      if (map[t.id]) { draft[map[t.id]] = t.value; markDirty(); }
    });
    el.addEventListener('change', (e) => {
      if (e.target.id === 'skill-enabled' && draft) {
        draft.enabled = e.target.checked; markDirty();
        const label = e.target.closest('.prompt-meta-row').querySelector('.field-label');
        if (label) label.textContent = draft.enabled ? '已启用，可在会话中调用' : '已禁用，不会出现在技能列表中';
      }
    });

    await boot();
    return () => { disposed = true; };
  }

  // ---------- MCP servers & tools ----------
  async function mountMcp(el, ctx) {
    let disposed = false;
    let tab = 'servers';
    let servers = [];
    let tools = [];
    let proxies = [];
    let loading = true;
    let loadError = null;
    let toolsLoading = false;
    let toolQuery = '';
    let toolServer = '';
    let refreshing = {};
    const page = () => el.querySelector('.page');

    function effectLabel(e) {
      return e === 'write' ? '写入' : e === 'exec' ? '执行' : '只读';
    }
    function effectBadge(e) {
      const cls = e === 'exec' ? 'red' : e === 'write' ? 'brass' : 'pine';
      return `<span class="badge ${cls}">${effectLabel(e)}</span>`;
    }
    function proxyName(id) {
      if (!id) return '';
      const p = proxies.find((x) => x.id === id);
      return p ? (p.name || id) : id;
    }

    async function boot() {
      el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载 MCP 配置…')}</div></div>`;
      try {
        const res = await Promise.all([api('/mcp/servers?limit=500'), api('/proxies?limit=500')]);
        servers = Array.isArray(res[0]) ? res[0] : [];
        proxies = Array.isArray(res[1]) ? res[1] : [];
        loading = false;
      } catch (err) {
        loading = false; loadError = err; renderAll(); return;
      }
      if (disposed) return;
      renderAll();
      if (tab === 'tools' || servers.length) loadTools();
    }

    async function loadTools() {
      toolsLoading = true;
      if (tab === 'tools') renderAll();
      try {
        const rows = await api('/mcp/tools?limit=1000');
        if (disposed) return;
        tools = Array.isArray(rows) ? rows : [];
      } catch (err) {
        if (disposed) return;
        toast(err.message || '加载 MCP 工具失败', 'error');
      }
      toolsLoading = false;
      if (tab === 'tools') renderAll();
    }

    function serverRowsHtml() {
      return servers.map((s) => {
        const busy = !!refreshing[s.id];
        const detail = s.transport === 'http' ? (s.url || '未填写地址') : [s.command].concat(s.args || []).filter(Boolean).join(' ');
        const envCount = Object.keys(s.env || {}).length + Object.keys(s.headers || {}).length;
        return `<div class="row-item has-wide-actions">
          <div class="row-icon">${icon('server', 17)}</div>
          <div class="row-main">
            <div class="row-title">${esc(s.name)}
              <span class="badge outline">${s.transport === 'http' ? 'HTTP' : 'stdio'}</span>
              ${s.enabled ? '' : '<span class="badge">已禁用</span>'}
              ${s.proxy_id ? `<span class="badge blue">代理 ${esc(proxyName(s.proxy_id))}</span>` : ''}
            </div>
            <div class="row-sub mono">${esc(shortenPath(detail || '未配置启动命令', 70))}</div>
            ${s.description ? `<div class="row-sub">${esc(s.description)}</div>` : ''}
            ${envCount ? `<div class="row-sub">${envCount} 项环境变量 / 请求头</div>` : ''}
          </div>
          <div class="row-actions">
            <button type="button" class="btn ghost sm" data-refresh-server="${esc(s.id)}" ${busy ? 'disabled' : ''}>${busy ? '<span class="spinner" style="width:12px;height:12px"></span> 刷新中' : icon('refresh', 13) + ' 刷新工具'}</button>
            <button type="button" class="btn ghost sm" data-edit-server="${esc(s.id)}">${icon('edit', 13)} 编辑</button>
            <button type="button" class="icon-btn sm" data-delete-server="${esc(s.id)}" aria-label="删除服务">${icon('trash', 15)}</button>
          </div>
        </div>`;
      }).join('');
    }

    function filteredTools() {
      const q = toolQuery.trim().toLowerCase();
      return tools.filter((t) => {
        if (toolServer && t.server_id !== toolServer) return false;
        if (!q) return true;
        return (t.name || '').toLowerCase().includes(q) || (t.server_name || '').toLowerCase().includes(q) || (t.description || '').toLowerCase().includes(q);
      });
    }

    function toolRowsHtml() {
      const list = filteredTools();
      if (!list.length) {
        return emptyHtml('mcp', tools.length ? '没有匹配的工具' : '还没有发现工具', tools.length ? '换一个关键词，或切换服务筛选。' : '添加并刷新一个 MCP 服务后，工具会出现在这里，你可以为每个工具设定只读、写入或执行权限。', '');
      }
      return list.map((t) => {
        const idx = tools.indexOf(t);
        return `<div class="row-item">
          <div class="row-icon">${icon('mcp', 17)}</div>
          <div class="row-main">
            <div class="row-title"><code>${esc(t.name)}</code> <span class="badge">${esc(t.server_name || t.server_id)}</span></div>
            <div class="row-sub">${esc(t.description || '没有说明')}</div>
          </div>
          <div class="row-actions">
            <button type="button" class="btn ghost sm" data-view-schema="${idx}">参数</button>
            <select class="select" data-tool-effect="${esc(t.server_id)}::${esc(t.name)}" aria-label="工具权限">
              <option value="read" ${t.effect === 'read' ? 'selected' : ''}>只读</option>
              <option value="write" ${t.effect === 'write' ? 'selected' : ''}>写入</option>
              <option value="exec" ${t.effect === 'exec' ? 'selected' : ''}>执行</option>
            </select>
            ${effectBadge(t.effect)}
          </div>
        </div>`;
      }).join('');
    }

    function renderAll() {
      if (!page()) return;
      if (loading) { el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载 MCP 配置…')}</div></div>`; return; }
      if (loadError) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(loadError)}</div></div>`;
        const b = el.querySelector('[data-retry]'); if (b) b.addEventListener('click', boot);
        return;
      }
      const enabledCount = servers.filter((s) => s.enabled).length;
      let body = '';
      if (tab === 'servers') {
        body = `<section class="panel">
          <div class="panel-head"><h2>服务</h2><span class="panel-note">MCP 服务对所有工作区可见；工作区只能使用其中全局已启用的服务</span></div>
          ${servers.length ? `<div class="list-rows">${serverRowsHtml()}</div>` : emptyHtml('server', '还没有 MCP 服务', '接入一个 stdio 或 HTTP 的 MCP 服务，把外部工具带进会话。', `<button class="btn primary" data-add-server>${icon('plus', 15)} 添加服务</button>`)}
        </section>`;
      } else {
        const opts = servers.map((s) => `<option value="${esc(s.id)}" ${s.id === toolServer ? 'selected' : ''}>${esc(s.name)}</option>`).join('');
        body = `<div class="page-toolbar">
            <input class="input" id="tool-search" placeholder="搜索工具名、服务或说明" value="${esc(toolQuery)}" style="max-width:300px" autocomplete="off">
            <select class="select" id="tool-server-filter" style="max-width:220px"><option value="">全部服务</option>${opts}</select>
            <span class="spacer"></span>
            <button type="button" class="btn ghost sm" data-reload-tools>${icon('refresh', 14)} 重新加载</button>
            <span class="badge">${fmtNum(filteredTools().length)} 个工具</span>
          </div>
          <section class="panel">${toolsLoading ? loadingHtml('正在加载工具…') : `<div class="list-rows">${toolRowsHtml()}</div>`}</section>`;
      }
      page().innerHTML = `${headHtml('MCP', '把外部工具服务接入 EMA。工具目录是全局的，每个工具可以单独标记为只读、写入或执行。',
        `<button class="btn primary" data-add-server>${icon('plus', 15)} 添加服务</button>`)}
        <div class="page-toolbar" style="margin-top:-12px">
          <div class="seg-control" role="tablist">
            <button class="${tab === 'servers' ? 'is-active' : ''}" data-mcp-tab="servers">服务 <span class="badge" style="margin-left:4px">${fmtNum(servers.length)}</span></button>
            <button class="${tab === 'tools' ? 'is-active' : ''}" data-mcp-tab="tools">工具目录 <span class="badge" style="margin-left:4px">${fmtNum(tools.length)}</span></button>
          </div>
          <span class="spacer"></span>
          <span class="badge">${fmtNum(enabledCount)} 个已启用</span>
        </div>
        ${body}`;
    }

    function openServerModal(existing) {
      const isEdit = !!existing;
      const s = existing || { name: '', description: '', transport: 'stdio', command: '', args: [], env: {}, url: '', headers: {}, enabled: true, proxy_id: null };
      let modal;
      modal = openModal({
        label: isEdit ? '编辑 MCP 服务' : '添加 MCP 服务',
        size: 'lg',
        dismissable: false,
        html: `<form class="modal-form" id="mcp-form">
          <div class="modal-head"><h2 class="modal-title">${isEdit ? '编辑 MCP 服务' : '添加 MCP 服务'}</h2><p class="modal-desc">stdio 服务通过本机命令启动，HTTP 服务连接远程地址。</p></div>
          <div class="modal-body">
            <div class="form-row">
              <label class="field"><span class="field-label">名称</span><input class="input" name="name" value="${esc(s.name)}" placeholder="例如 filesystem" required autocomplete="off"></label>
              <label class="field"><span class="field-label">传输方式</span>
                <select class="select" name="transport">
                  <option value="stdio" ${s.transport === 'stdio' ? 'selected' : ''}>stdio（本机命令）</option>
                  <option value="http" ${s.transport === 'http' ? 'selected' : ''}>HTTP（远程地址）</option>
                </select>
              </label>
            </div>
            <label class="field"><span class="field-label">一句话说明</span><input class="input" name="description" value="${esc(s.description || '')}" placeholder="显示给模型的服务简介" autocomplete="off"></label>
            <div data-transport="stdio" ${s.transport === 'http' ? 'style="display:none"' : ''}>
              <label class="field"><span class="field-label">启动命令</span><input class="input mono" name="command" value="${esc(s.command || '')}" placeholder="npx" autocomplete="off"></label>
              <label class="field"><span class="field-label">参数（每行一个）</span><textarea class="textarea mono" name="args" rows="3" placeholder="-y&#10;@modelcontextprotocol/server-filesystem&#10;/path">${esc((s.args || []).join('\n'))}</textarea></label>
              <label class="field"><span class="field-label">环境变量（每行 KEY=value）</span><textarea class="textarea mono" name="env" rows="3" placeholder="API_KEY=...">${esc(kvToText(s.env || {}))}</textarea></label>
            </div>
            <div data-transport="http" ${s.transport === 'stdio' ? 'style="display:none"' : ''}>
              <label class="field"><span class="field-label">服务地址</span><input class="input mono" name="url" value="${esc(s.url || '')}" placeholder="https://example.com/mcp" autocomplete="off"></label>
              <label class="field"><span class="field-label">请求头（每行 Name: value）</span><textarea class="textarea mono" name="headers" rows="3" placeholder="Authorization: Bearer ...">${esc(headerToText(s.headers || {}))}</textarea></label>
            </div>
            <div class="form-row">
              <label class="field"><span class="field-label">代理</span>
                <select class="select" name="proxy_id">
                  <option value="">不使用代理</option>
                  ${proxies.map((p) => `<option value="${esc(p.id)}" ${s.proxy_id === p.id ? 'selected' : ''}>${esc(p.name || p.id)}</option>`).join('')}
                </select>
              </label>
              <div class="field"><span class="field-label">状态</span>
                <label class="switch" style="height:38px"><input type="checkbox" name="enabled" ${s.enabled ? 'checked' : ''}><span class="switch-track"></span></label>
              </div>
            </div>
            <div class="login-error" id="mcp-error" role="alert"></div>
          </div>
          <div class="modal-foot"><button type="button" class="btn ghost" data-act="cancel">取消</button><button type="submit" class="btn primary">${isEdit ? '保存更改' : '添加服务'}</button></div>
        </form>`,
        onMount(m) {
          const form = m.$('#mcp-form');
          const errEl = m.$('#mcp-error');
          const transportSel = form.transport;
          const syncTransport = () => {
            m.$$('[data-transport]').forEach((box) => {
              box.style.display = box.getAttribute('data-transport') === transportSel.value ? '' : 'none';
            });
          };
          transportSel.addEventListener('change', syncTransport);
          m.$('[data-act="cancel"]').addEventListener('click', () => m.close());
          form.addEventListener('submit', async (e) => {
            e.preventDefault();
            errEl.classList.remove('is-visible');
            const transport = transportSel.value;
            const body = {
              name: form.name.value.trim(),
              description: form.description.value.trim(),
              transport,
              enabled: form.enabled.checked,
              proxy_id: form.proxy_id.value || null,
            };
            if (!body.name) { form.name.focus(); return; }
            if (transport === 'stdio') {
              body.command = form.command.value.trim() || null;
              body.args = splitLines(form.args.value);
              body.env = parseKV(form.env.value, '=');
              body.url = null;
              body.headers = {};
              if (!body.command) { errEl.textContent = 'stdio 服务需要填写启动命令。'; errEl.classList.add('is-visible'); form.command.focus(); return; }
            } else {
              body.url = form.url.value.trim() || null;
              body.headers = parseHeaders(form.headers.value);
              body.command = null;
              body.args = [];
              body.env = {};
              if (!/^https?:\/\/\S+/.test(body.url || '')) { errEl.textContent = 'HTTP 服务需要以 http:// 或 https:// 开头的地址。'; errEl.classList.add('is-visible'); form.url.focus(); return; }
            }
            m.setBusy(true);
            try {
              if (isEdit) await api('/mcp/servers/' + encodeURIComponent(existing.id), { method: 'PATCH', body });
              else await api('/mcp/servers', { method: 'POST', body });
              m.close();
              toast(isEdit ? 'MCP 服务已保存' : 'MCP 服务已添加', 'success');
              if (E.app && E.app.refreshSessions) E.app.refreshSessions();
              await boot();
            } catch (err) {
              errEl.textContent = err.message || '保存失败';
              errEl.classList.add('is-visible');
              m.setBusy(false);
            }
          });
        },
      });
    }

    function viewSchema(tool) {
      const json = JSON.stringify(tool.input_schema || {}, null, 2);
      let modal;
      modal = openModal({
        label: tool.name + ' 参数结构',
        size: 'lg',
        html: `<div class="modal-head"><h2 class="modal-title"><code>${esc(tool.name)}</code></h2><p class="modal-desc">${esc(tool.server_name || tool.server_id)} · ${esc(tool.description || '没有说明')}</p></div>
          <div class="modal-body"><pre class="preview-text" style="max-height:55vh">${esc(json)}</pre></div>
          <div class="modal-foot"><button type="button" class="btn ghost" data-copy-schema>${icon('copy', 14)} 复制 JSON</button><button type="button" class="btn primary" data-act="close">关闭</button></div>`,
        onMount(m) {
          m.$('[data-act="close"]').addEventListener('click', () => m.close());
          m.$('[data-copy-schema]').addEventListener('click', () => copyText(json, '已复制参数结构'));
        },
      });
    }

    el.addEventListener('click', async (e) => {
      const tabBtn = e.target.closest('[data-mcp-tab]');
      if (tabBtn) {
        const next = tabBtn.getAttribute('data-mcp-tab');
        if (next === tab) return;
        tab = next;
        renderAll();
        if (tab === 'tools' && !tools.length && !toolsLoading) loadTools();
        return;
      }
      if (e.target.closest('[data-add-server]')) { openServerModal(null); return; }
      const editBtn = e.target.closest('[data-edit-server]');
      if (editBtn) {
        const s = servers.find((x) => x.id === editBtn.getAttribute('data-edit-server'));
        if (s) openServerModal(s);
        return;
      }
      const delBtn = e.target.closest('[data-delete-server]');
      if (delBtn) {
        const s = servers.find((x) => x.id === delBtn.getAttribute('data-delete-server'));
        if (!s) return;
        const ok = await confirmDialog({ title: '删除这个 MCP 服务？', message: `“${s.name}”及其已缓存的工具目录会被移除。`, confirmLabel: '删除服务', danger: true });
        if (!ok) return;
        try {
          await api('/mcp/servers/' + encodeURIComponent(s.id), { method: 'DELETE' });
          toast('MCP 服务已删除', 'success');
          tools = tools.filter((t) => t.server_id !== s.id);
          await boot();
        } catch (err) { toast(err.message || '删除失败', 'error'); }
        return;
      }
      const refreshBtn = e.target.closest('[data-refresh-server]');
      if (refreshBtn) {
        const id = refreshBtn.getAttribute('data-refresh-server');
        if (refreshing[id]) return;
        refreshing[id] = true; renderAll();
        try {
          const list = await api('/mcp/servers/' + encodeURIComponent(id) + '/refresh', { method: 'POST' });
          if (disposed) return;
          const rows = Array.isArray(list) ? list : [];
          tools = tools.filter((t) => t.server_id !== id).concat(rows);
          toast(`已刷新，发现 ${rows.length} 个工具`, 'success');
        } catch (err) {
          toast(err.message || '刷新工具失败', 'error');
        }
        refreshing[id] = false;
        renderAll();
        return;
      }
      if (e.target.closest('[data-reload-tools]')) { loadTools(); return; }
      const schemaBtn = e.target.closest('[data-view-schema]');
      if (schemaBtn) {
        const t = tools[Number(schemaBtn.getAttribute('data-view-schema'))];
        if (t) viewSchema(t);
        return;
      }
    });

    el.addEventListener('input', (e) => {
      if (e.target.id === 'tool-search') {
        toolQuery = e.target.value;
        const pos = e.target.selectionStart;
        renderAll();
        const next = page().querySelector('#tool-search');
        if (next) { next.focus(); try { next.setSelectionRange(pos, pos); } catch (err) {} }
      }
    });
    el.addEventListener('change', async (e) => {
      if (e.target.id === 'tool-server-filter') { toolServer = e.target.value; renderAll(); return; }
      const sel = e.target.closest('[data-tool-effect]');
      if (sel) {
        const raw = sel.getAttribute('data-tool-effect');
        const idx = raw.indexOf('::');
        const serverId = raw.slice(0, idx);
        const name = raw.slice(idx + 2);
        const effect = sel.value;
        sel.disabled = true;
        try {
          await api(`/mcp/tools/${encodeURIComponent(serverId)}/${encodeURIComponent(name)}`, { method: 'PATCH', body: { effect } });
          const t = tools.find((x) => x.server_id === serverId && x.name === name);
          if (t) t.effect = effect;
          toast(`已将 ${name} 标记为${effectLabel(effect)}`, 'success');
          if (E.app && E.app.refreshSessions) E.app.refreshSessions();
        } catch (err) {
          toast(err.message || '更新工具权限失败', 'error');
        }
        renderAll();
      }
    });

    await boot();
    return () => { disposed = true; };
  }

  // ---------- proxies ----------
  async function mountProxies(el, ctx) {
    let disposed = false;
    let proxies = [];
    let loading = true;
    let loadError = null;
    let testing = {};
    let results = {};
    const page = () => el.querySelector('.page');

    async function boot() {
      el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载代理…')}</div></div>`;
      try {
        const rows = await api('/proxies?limit=500');
        proxies = Array.isArray(rows) ? rows : [];
        loading = false;
      } catch (err) { loading = false; loadError = err; }
      if (disposed) return;
      renderAll();
    }

    function renderAll() {
      if (!page()) return;
      if (loading) { el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载代理…')}</div></div>`; return; }
      if (loadError) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(loadError)}</div></div>`;
        const b = el.querySelector('[data-retry]'); if (b) b.addEventListener('click', boot);
        return;
      }
      const rows = proxies.map((p) => {
        const res = results[p.id];
        const busy = !!testing[p.id];
        return `<div class="row-item has-wide-actions">
          <div class="row-icon">${icon('globe', 17)}</div>
          <div class="row-main">
            <div class="row-title">${esc(p.name)}
              ${p.username ? `<span class="badge">${esc(p.username)}</span>` : ''}
              ${p.has_password ? '<span class="badge outline">已保存密码</span>' : ''}
            </div>
            <div class="row-sub mono">${esc(p.url)}</div>
            <div class="ws-meta-row">
              ${p.no_proxy ? `<span class="mono">绕过：${esc(p.no_proxy)}</span><span class="dot"></span>` : ''}
              <span>创建于 ${esc(fmtDate(p.created_at))}</span>
            </div>
            ${res ? `<div class="row-sub" style="color:${res.ok ? 'var(--ok)' : 'var(--danger)'}">${esc(res.ok ? '连通' : '测试失败')}${res.status ? ' · HTTP ' + res.status : ''} · ${fmtNum(res.latency_ms)} ms${res.message ? ' · ' + esc(res.message) : ''}</div>` : ''}
          </div>
          <div class="row-actions">
            <button type="button" class="btn ghost sm" data-test-proxy="${esc(p.id)}" ${busy ? 'disabled' : ''}>${busy ? '<span class="spinner" style="width:12px;height:12px"></span> 测试中' : icon('play', 13) + ' 测试'}</button>
            <button type="button" class="btn ghost sm" data-edit-proxy="${esc(p.id)}">${icon('edit', 13)} 编辑</button>
            <button type="button" class="icon-btn sm" data-delete-proxy="${esc(p.id)}" aria-label="删除代理">${icon('trash', 15)}</button>
          </div>
        </div>`;
      }).join('');
      page().innerHTML = `${headHtml('代理', '为模型请求、MCP 服务和模型列表统一配置出站代理。密码只保存在数据库中，不会回显。',
        `<button class="btn primary" data-add-proxy>${icon('plus', 15)} 添加代理</button>`)}
        <section class="panel">
          ${proxies.length ? `<div class="list-rows">${rows}</div>` : emptyHtml('globe', '还没有代理', '添加一个 HTTP 或 SOCKS 代理，然后在设置、模型提供方或 MCP 服务中引用它。', `<button class="btn primary" data-add-proxy>${icon('plus', 15)} 添加代理</button>`)}
        </section>`;
    }

    function openProxyModal(existing) {
      const isEdit = !!existing;
      const p = existing || { name: '', url: '', no_proxy: '', username: '', has_password: false };
      let modal;
      modal = openModal({
        label: isEdit ? '编辑代理' : '添加代理',
        size: 'md',
        dismissable: false,
        html: `<form class="modal-form" id="proxy-form">
          <div class="modal-head"><h2 class="modal-title">${isEdit ? '编辑代理' : '添加代理'}</h2><p class="modal-desc">${isEdit ? '留空密码表示保持原密码不变。' : '支持 HTTP、HTTPS 与 SOCKS5 代理地址。'}</p></div>
          <div class="modal-body">
            <label class="field"><span class="field-label">名称</span><input class="input" name="name" value="${esc(p.name)}" placeholder="例如 公司出口" required autocomplete="off"></label>
            <label class="field"><span class="field-label">代理地址</span><input class="input mono" name="url" value="${esc(p.url)}" placeholder="http://127.0.0.1:7890" required autocomplete="off"></label>
            <label class="field"><span class="field-label">不走代理的地址（可选）</span><input class="input mono" name="no_proxy" value="${esc(p.no_proxy || '')}" placeholder="localhost,127.0.0.1,.internal" autocomplete="off"><span class="field-hint">逗号分隔的主机名或后缀。</span></label>
            <div class="form-row">
              <label class="field"><span class="field-label">用户名（可选）</span><input class="input" name="username" value="${esc(p.username || '')}" autocomplete="off"></label>
              <label class="field"><span class="field-label">密码${isEdit && p.has_password ? '（留空保持不变）' : '（可选）'}</span><input class="input" name="password" type="password" placeholder="${isEdit && p.has_password ? '已保存密码' : ''}" autocomplete="new-password"></label>
            </div>
            <div class="login-error" id="proxy-error" role="alert"></div>
          </div>
          <div class="modal-foot"><button type="button" class="btn ghost" data-act="cancel">取消</button><button type="submit" class="btn primary">${isEdit ? '保存更改' : '添加代理'}</button></div>
        </form>`,
        onMount(m) {
          const form = m.$('#proxy-form');
          const errEl = m.$('#proxy-error');
          m.$('[data-act="cancel"]').addEventListener('click', () => m.close());
          form.addEventListener('submit', async (e) => {
            e.preventDefault();
            errEl.classList.remove('is-visible');
            const body = {
              name: form.name.value.trim(),
              url: form.url.value.trim(),
              no_proxy: form.no_proxy.value.trim(),
              username: form.username.value.trim() || null,
            };
            if (!body.name || !body.url) { errEl.textContent = '请填写名称和代理地址。'; errEl.classList.add('is-visible'); return; }
            const pw = form.password.value;
            if (pw) body.password = pw;
            else if (!isEdit) body.password = null;
            m.setBusy(true);
            try {
              if (isEdit) await api('/proxies/' + encodeURIComponent(existing.id), { method: 'PATCH', body });
              else await api('/proxies', { method: 'POST', body });
              m.close();
              toast(isEdit ? '代理已保存' : '代理已添加', 'success');
              await boot();
            } catch (err) {
              errEl.textContent = err.message || '保存失败';
              errEl.classList.add('is-visible');
              m.setBusy(false);
            }
          });
        },
      });
    }

    el.addEventListener('click', async (e) => {
      if (e.target.closest('[data-add-proxy]')) { openProxyModal(null); return; }
      const editBtn = e.target.closest('[data-edit-proxy]');
      if (editBtn) {
        const p = proxies.find((x) => x.id === editBtn.getAttribute('data-edit-proxy'));
        if (p) openProxyModal(p);
        return;
      }
      const testBtn = e.target.closest('[data-test-proxy]');
      if (testBtn) {
        const id = testBtn.getAttribute('data-test-proxy');
        if (testing[id]) return;
        testing[id] = true; renderAll();
        try {
          const res = await api('/proxies/' + encodeURIComponent(id) + '/test', { method: 'POST', body: {} });
          if (disposed) return;
          results[id] = res;
          toast(res.ok ? `代理连通（${res.latency_ms} ms）` : `代理测试失败：${res.message || '无法连接'}`, res.ok ? 'success' : 'error');
        } catch (err) {
          toast(err.message || '测试失败', 'error');
        }
        testing[id] = false;
        renderAll();
        return;
      }
      const delBtn = e.target.closest('[data-delete-proxy]');
      if (delBtn) {
        const p = proxies.find((x) => x.id === delBtn.getAttribute('data-delete-proxy'));
        if (!p) return;
        const ok = await confirmDialog({ title: '删除这个代理？', message: `“${p.name}”会被移除，引用它的配置将回退为直连。`, confirmLabel: '删除代理', danger: true });
        if (!ok) return;
        try {
          await api('/proxies/' + encodeURIComponent(p.id), { method: 'DELETE' });
          toast('代理已删除', 'success');
          await boot();
        } catch (err) { toast(err.message || '删除失败', 'error'); }
      }
    });

    await boot();
    return () => { disposed = true; };
  }

  // ---------- settings ----------
  async function mountSettings(el, ctx) {
    let disposed = false;
    let tab = 'general';
    let projects = [];
    let proxies = [];
    let mcpServers = [];
    let view = null;          // global ConfigView
    let projectView = null;   // project ConfigView
    let projectId = '';
    let pendingGlobal = {};
    let pendingProject = {};
    let loading = true;
    let loadError = null;
    let compact = null;
    let compactDirty = false;
    let blacklist = null;
    let blacklistLoading = false;
    let diag = null;
    let diagLoading = false;
    let diagError = null;
    let backupResult = null;
    let backingUp = false;
    let pwBusy = false;
    let saveError = '';
    const page = () => el.querySelector('.page');

    const TABS = [
      { id: 'general', label: '常规', icon: 'settings' },
      { id: 'model', label: '模型与上下文', icon: 'model' },
      { id: 'tools', label: '工具与审批', icon: 'shield' },
      { id: 'subagents', label: '子代理', icon: 'spark' },
      { id: 'storage', label: '存储与备份', icon: 'server' },
      { id: 'security', label: '安全与诊断', icon: 'key' },
    ];

    const q = ctx && ctx.query ? ctx.query : {};
    if (q.tab && TABS.some((t) => t.id === q.tab)) tab = q.tab;

    function getPath(obj, key) {
      const parts = key.split('.');
      let cur = obj;
      for (const part of parts) {
        if (cur == null) return undefined;
        cur = cur[part];
      }
      return cur;
    }
    function storeFor(scope) { return scope === 'project' ? pendingProject : pendingGlobal; }
    function viewFor(scope) { return scope === 'project' ? projectView : view; }
    function hasPending(store, key) { return Object.prototype.hasOwnProperty.call(store, key); }
    function effective(scope, key) {
      const store = storeFor(scope);
      if (hasPending(store, key)) return store[key];
      const v = viewFor(scope);
      return v ? getPath(v.config, key) : undefined;
    }
    function markPending(scope, key, value) {
      const store = storeFor(scope);
      const v = viewFor(scope);
      const base = v ? getPath(v.config, key) : undefined;
      if (JSON.stringify(base) === JSON.stringify(value)) delete store[key];
      else store[key] = value;
      saveError = '';
      updateSaveBar();
    }
    function pendingCount(scope) { return Object.keys(storeFor(scope)).length; }
    function updateSaveBar() {
      if (!page()) return;
      const scope = tab === 'workspace' ? 'project' : 'global';
      const n = pendingCount(scope);
      const bar = page().querySelector('.save-bar');
      if (bar) {
        bar.classList.toggle('is-dirty', n > 0);
        const msg = bar.querySelector('[data-save-msg]');
        if (msg) msg.textContent = n ? `${n} 项未保存的更改` : '所有更改已保存';
        const saveBtn = bar.querySelector('[data-save-config]');
        if (saveBtn) { saveBtn.disabled = n === 0; saveBtn.textContent = saveBtn.getAttribute('data-saving') === '1' ? '正在保存…' : '保存更改'; }
        const discardBtn = bar.querySelector('[data-discard-config]');
        if (discardBtn) discardBtn.disabled = n === 0;
      }
      const errBox = page().querySelector('#settings-error');
      if (errBox) {
        if (saveError) { errBox.textContent = saveError; errBox.classList.add('is-visible'); }
        else { errBox.classList.remove('is-visible'); errBox.textContent = ''; }
      }
    }

    function srcBadge(scope, key) {
      const v = viewFor(scope);
      const src = v ? sourceOf(v, key) : 'default';
      const label = src === 'project' ? '工作区覆盖' : src === 'global' ? '全局设置' : '';
      if (!label) return '';
      return `<span class="source-tag" title="该值的来源">${label}</span>`;
    }
    function resetBtn(scope, key) {
      const v = viewFor(scope);
      const src = v ? sourceOf(v, key) : 'default';
      if (src === 'project') return `<button type="button" class="btn ghost sm" data-reset-key="${esc(key)}" data-reset-scope="project">恢复继承</button>`;
      if (scope === 'global' && src === 'global') return `<button type="button" class="btn ghost sm" data-reset-key="${esc(key)}" data-reset-scope="global">恢复默认</button>`;
      return '';
    }
    function rowHtml(scope, key, label, desc, controlHtml, opts) {
      opts = opts || {};
      return `<div class="setting-row ${opts.rowClass || ''}">
        <div class="setting-main">
          <div class="setting-label">${esc(label)} ${srcBadge(scope, key)}</div>
          ${desc ? `<div class="setting-desc">${desc}</div>` : ''}
        </div>
        <div class="setting-control ${opts.controlClass || ''}">${controlHtml}${opts.noReset ? '' : resetBtn(scope, key)}</div>
      </div>`;
    }
    function switchHtml(scope, key) {
      const on = !!effective(scope, key);
      return `<label class="switch"><input type="checkbox" data-cfg-key="${esc(key)}" data-cfg-scope="${scope}" data-kind="switch" ${on ? 'checked' : ''}><span class="switch-track"></span></label>`;
    }
    function numberHtml(scope, key, attrs) {
      const val = effective(scope, key);
      return `<input class="input mono" type="number" ${attrs || ''} data-cfg-key="${esc(key)}" data-cfg-scope="${scope}" data-kind="number" value="${esc(cfgNum(val))}">`;
    }
    function textHtml(scope, key, placeholder, nullish) {
      const val = effective(scope, key);
      return `<input class="input ${nullish ? '' : 'mono'}" type="text" data-cfg-key="${esc(key)}" data-cfg-scope="${scope}" data-kind="${nullish ? 'text-null' : 'text'}" value="${val == null ? '' : esc(String(val))}" placeholder="${esc(placeholder || '')}" autocomplete="off">`;
    }
    function textareaHtml(scope, key, rows, placeholder, mono) {
      const val = effective(scope, key);
      return `<textarea class="textarea ${mono ? 'mono' : ''}" rows="${rows || 5}" data-cfg-key="${esc(key)}" data-cfg-scope="${scope}" data-kind="lines" placeholder="${esc(placeholder || '')}">${esc(Array.isArray(val) ? val.join('\n') : (val || ''))}</textarea>`;
    }
    function longTextHtml(scope, key, rows, placeholder) {
      const val = effective(scope, key);
      return `<textarea class="textarea" rows="${rows || 8}" data-cfg-key="${esc(key)}" data-cfg-scope="${scope}" data-kind="text" placeholder="${esc(placeholder || '')}">${esc(val || '')}</textarea>`;
    }
    function selectHtml(scope, key, options, kind) {
      const val = effective(scope, key);
      const k = kind || 'select';
      return `<select class="select" data-cfg-key="${esc(key)}" data-cfg-scope="${scope}" data-kind="${k}">${options.map((o) => {
        const selected = k === 'select-null'
          ? (val == null ? o.value === '__null__' : String(val) === String(o.value))
          : String(val == null ? '' : val) === String(o.value);
        return `<option value="${esc(o.value)}" ${selected ? 'selected' : ''}>${esc(o.label)}</option>`;
      }).join('')}</select>`;
    }

    // Models configured on the 模型 page, grouped by provider. Falls back to
    // the legacy single-connection model when no provider map exists.
    function modelCatalog(scope) {
      const providers = effective(scope, 'model.providers') || {};
      const out = [];
      Object.keys(providers).forEach((pid) => {
        const p = providers[pid] || {};
        const models = Array.isArray(p.models) ? p.models.filter((m) => typeof m === 'string' && m.trim()) : [];
        if (!models.length) return;
        out.push({ id: pid, name: p.name || pid, models });
      });
      if (!out.length) {
        const model = effective(scope, 'model.model');
        const provider = effective(scope, 'model.provider') || '';
        if (typeof model === 'string' && model.trim()) {
          out.push({ id: provider, name: provider || '当前模型', models: [model] });
        }
      }
      return out;
    }

    // Dropdown for policy.approval_model: null means "follow the active model".
    function approvalModelHtml(scope) {
      const raw = effective(scope, 'policy.approval_model');
      const current = raw == null ? '' : String(raw).trim();
      const catalog = modelCatalog(scope);
      const seen = new Set();
      let opts = `<option value="__null__" ${current === '' ? 'selected' : ''}>留空：跟随当前模型</option>`;
      catalog.forEach((p) => {
        const items = p.models.filter((m) => {
          if (seen.has(m)) return false;
          seen.add(m);
          return true;
        });
        if (!items.length) return;
        opts += `<optgroup label="${esc(p.name)}">${items.map((m) => `<option value="${esc(m)}" ${current === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</optgroup>`;
      });
      if (current && !seen.has(current)) {
        opts += `<option value="${esc(current)}" selected>${esc(current)}（不在已配置模型中）</option>`;
      }
      return `<select class="select" data-cfg-key="policy.approval_model" data-cfg-scope="${scope}" data-kind="select-null">${opts}</select>`;
    }

    function allowedModelsSummary(scope) {
      const raw = effective(scope, 'subagents.allowed_models');
      const n = Array.isArray(raw) ? raw.length : 0;
      return n ? `已选择 ${n} 个模型：子代理只能使用勾选的模型。` : '未勾选任何模型：允许所有已配置模型。';
    }

    // Multi-select checkboxes for subagents.allowed_models (provider/model).
    function allowedModelsHtml(scope) {
      const raw = effective(scope, 'subagents.allowed_models');
      const selected = Array.isArray(raw) ? raw.map(String) : [];
      const catalog = modelCatalog(scope);
      const rows = [];
      const known = new Set();
      catalog.forEach((p) => {
        p.models.forEach((m) => {
          const entry = `${p.id}/${m}`;
          if (known.has(entry)) return;
          known.add(entry);
          rows.push({ entry, stale: false });
        });
      });
      selected.forEach((entry) => {
        if (known.has(entry)) return;
        known.add(entry);
        rows.push({ entry, stale: true });
      });
      if (!rows.length) {
        return '<div class="row-sub">还没有配置任何模型，请先在「模型」页面添加提供方与模型。</div>';
      }
      return `<div class="check-list model-check-list">${rows.map((r) => {
        const checked = selected.includes(r.entry);
        return `<label class="check-row">
          <input type="checkbox" data-cfg-key="subagents.allowed_models" data-cfg-scope="${scope}" data-kind="checkbox-group" value="${esc(r.entry)}" ${checked ? 'checked' : ''}>
          <span class="check-main"><span class="check-title"><code>${esc(r.entry)}</code>${r.stale ? ' <span class="badge brass">未在模型列表中</span>' : ''}</span></span>
        </label>`;
      }).join('')}</div>`;
    }

    async function boot() {
      el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载设置…')}</div></div>`;
      try {
        const res = await Promise.all([
          api('/config'),
          api('/projects'),
          api('/proxies?limit=500'),
          api('/mcp/servers?limit=500'),
          api('/compact/prompts'),
        ]);
        if (disposed) return;
        view = res[0];
        projects = Array.isArray(res[1]) ? res[1] : [];
        proxies = Array.isArray(res[2]) ? res[2] : [];
        mcpServers = Array.isArray(res[3]) ? res[3] : [];
        compact = res[4];
        const ids = projects.map((x) => (x.project ? x.project.id : x.id));
        if (projectId && !ids.includes(projectId)) projectId = ids[0] || '';
        if (!projectId && ids.length) projectId = ids[0];
        if (tab === 'workspace' && projectId) {
          try { projectView = await api('/config?project_id=' + encodeURIComponent(projectId)); } catch (e) { projectView = null; }
        }
        loading = false;
      } catch (err) {
        if (disposed) return;
        loading = false; loadError = err;
      }
      renderAll();
      if (tab === 'security') { loadBlacklist(); }
    }

    async function loadProjectView(pid) {
      if (!pid) { projectView = null; return; }
      try {
        projectView = await api('/config?project_id=' + encodeURIComponent(pid));
      } catch (err) {
        projectView = null;
        toast(err.message || '加载工作区配置失败', 'error');
      }
    }
    async function loadBlacklist() {
      blacklistLoading = true;
      if (tab === 'security') renderAll();
      try {
        const rows = await api('/auth/blacklist');
        blacklist = Array.isArray(rows) ? rows : [];
      } catch (err) {
        blacklist = [];
        toast(err.message || '加载登录限制名单失败', 'error');
      }
      blacklistLoading = false;
      if (tab === 'security' && !disposed) renderAll();
    }

    function saveBarHtml(scope) {
      const n = pendingCount(scope);
      return `<div class="save-bar ${n ? 'is-dirty' : ''}">
        <span class="save-msg" data-save-msg>${n ? `${n} 项未保存的更改` : '所有更改已保存'}</span>
        <button type="button" class="btn ghost sm" data-discard-config ${n ? '' : 'disabled'}>放弃更改</button>
        <button type="button" class="btn primary sm" data-save-config ${n ? '' : 'disabled'}>保存更改</button>
      </div>`;
    }

    function globalTabHtml() {
      const scope = 'global';
      if (tab === 'general') {
        const addr = `http://${view.config.web.host}:${view.config.web.port}`;
        return `<div class="settings-stack">
          <section class="panel"><div class="panel-head"><h2>界面与行为</h2><span class="panel-note">作用于当前浏览器与所有新会话</span></div><div class="panel-body">
            ${rowHtml(scope, 'web.enter_to_send', '回车发送消息', '开启后，按 Enter 发送、Shift+Enter 换行；关闭后使用 Ctrl/⌘+Enter 发送。', switchHtml(scope, 'web.enter_to_send'))}
            ${rowHtml(scope, 'web.notify_on_finish', '运行结束时通知', '运行结束时播放提示音；出现需要人工审批的调用时也会响铃提醒。', switchHtml(scope, 'web.notify_on_finish'))}
            ${rowHtml(scope, 'web.open_browser_on_start', '启动时打开浏览器', '服务启动后自动打开当前地址。', switchHtml(scope, 'web.open_browser_on_start'))}
            ${rowHtml(scope, 'web.session_days', '登录保持天数', '使用访问密码登录后，会话在多少天内有效。', numberHtml(scope, 'web.session_days', 'min="1" max="365"'), {})}
          </div></section>
          <section class="panel"><div class="panel-head"><h2>服务监听</h2></div><div class="panel-body">
            <div class="setting-row"><div class="setting-main"><div class="setting-label">当前监听地址</div><div class="setting-desc">修改监听地址或端口需要编辑配置文件并重启服务，这里只读展示。</div></div><div class="setting-control"><code class="mono">${esc(addr)}</code></div></div>
            ${rowHtml(scope, 'net.proxy_id', '全局出站代理', '模型请求、模型列表和 HTTP MCP 服务默认使用这个代理；会话或提供方可以单独覆盖。', `<select class="select" data-cfg-key="net.proxy_id" data-cfg-scope="${scope}" data-kind="select-null"><option value="__null__" ${effective(scope, 'net.proxy_id') == null ? 'selected' : ''}>直连（不设置全局代理）</option><option value="none" ${effective(scope, 'net.proxy_id') === 'none' ? 'selected' : ''}>强制直连（覆盖上层代理）</option>${proxies.map((p) => `<option value="${esc(p.id)}" ${effective(scope, 'net.proxy_id') === p.id ? 'selected' : ''}>${esc(p.name || p.id)}</option>`).join('')}</select>`)}
          </div></section>
          ${saveBarHtml(scope)}
        </div>`;
      }
      if (tab === 'model') {
        const compactCustom = compact && compact.custom;
        return `<div class="settings-stack">
          <section class="panel"><div class="panel-head"><h2>模型默认值</h2><span class="panel-note">提供方与模型目录在「模型」页面管理</span></div><div class="panel-body">
            ${rowHtml(scope, 'model.max_output_tokens', '默认最大输出 tokens', '模型未单独设置时使用的单次回复上限。', numberHtml(scope, 'model.max_output_tokens', 'min="1"'), {})}
            ${rowHtml(scope, 'model.temperature', '默认温度', '模型未单独设置时使用的采样温度，范围 0 到 2。', numberHtml(scope, 'model.temperature', 'step="0.1" min="0" max="2"'), {})}
            ${rowHtml(scope, 'model.reasoning_effort', '默认推理强度', '未在模型参数中指定时，发送给支持推理模型的强度。', selectHtml(scope, 'model.reasoning_effort', [
              { value: '__null__', label: '不发送（默认）' }, { value: 'low', label: '低' }, { value: 'medium', label: '中' }, { value: 'high', label: '高' },
            ], 'select-null'), {})}
          </div></section>
          <section class="panel"><div class="panel-head"><h2>上下文</h2></div><div class="panel-body">
            ${rowHtml(scope, 'context.window', '上下文窗口 tokens', '模型未单独设置上下文窗口时使用的默认值。', numberHtml(scope, 'context.window', 'min="1"'), {})}
            ${rowHtml(scope, 'context.compact_at', '自动压缩阈值', '上下文占用达到窗口的比例时触发压缩，例如 0.92 表示 92%。', numberHtml(scope, 'context.compact_at', 'step="0.01" min="0.1" max="0.99"'), {})}
            ${rowHtml(scope, 'context.compact_model', '压缩使用的模型', '留空使用当前会话模型；填写模型名可指定一个更便宜的模型来生成摘要。', textHtml(scope, 'context.compact_model', '留空使用当前模型', true), {})}
            ${rowHtml(scope, 'context.cache_warn_ratio', '缓存命中警告阈值', '缓存命中率低于该比例时在会话统计中给出提示。', numberHtml(scope, 'context.cache_warn_ratio', 'step="0.05" min="0" max="1"'), {})}
          </div></section>
          <section class="panel"><div class="panel-head"><h2>压缩摘要提示词</h2>
            <span class="badge ${compactCustom ? 'brass' : ''}" id="compact-badge">${compactCustom ? '自定义' : '内置默认'}</span></div><div class="panel-body">
            <div class="field"><span class="field-label">摘要提示词</span>
              <textarea class="textarea mono" id="compact-prompt" rows="12" spellcheck="false">${esc(compact ? compact.summary : '')}</textarea>
              <span class="field-hint">压缩对话时发送给模型的指令，最长 65536 字节。<span id="compact-count"></span></span>
            </div>
            <div class="prompt-editor-head" style="margin-top:10px">
              <div class="row-sub">${compactCustom ? '当前使用自定义提示词。' : '当前使用内置提示词，可复制后按需修改。'}</div>
              <div class="row-actions">
                <button type="button" class="btn ghost sm" data-reset-compact ${compactCustom ? '' : 'disabled'}>${icon('refresh', 14)} 恢复内置</button>
                <button type="button" class="btn primary sm" data-save-compact ${compactDirty ? '' : 'disabled'}>保存压缩提示词</button>
              </div>
            </div>
          </div></section>
          ${saveBarHtml(scope)}
        </div>`;
      }
      if (tab === 'tools') {
        return `<div class="settings-stack">
          <section class="panel"><div class="panel-head"><h2>工具输出与超时</h2></div><div class="panel-body">
            ${rowHtml(scope, 'tools.max_output_bytes', '工具输出字节上限', '0 表示不限制（默认）；大于 0 时，单次工具结果保存的最大字节数，超出部分会被截断。', numberHtml(scope, 'tools.max_output_bytes', 'min="0" step="1024"'), {})}
            ${rowHtml(scope, 'tools.max_output_tokens', '工具结果 token 上限', '进入模型提示词的工具结果最大 token 数；完整输出仍保存在会话记录中。', numberHtml(scope, 'tools.max_output_tokens', 'min="256" step="256"'), {})}
            ${rowHtml(scope, 'tools.max_wait_ms', '单次工具调用超时（毫秒）', '工具调用超过该时长会被终止，例如 1800000 表示 30 分钟。', numberHtml(scope, 'tools.max_wait_ms', 'min="1000" step="1000"'), {})}
            ${rowHtml(scope, 'tools.readonly_commands', '只读命令白名单', '每行一条命令前缀。在拒绝与 AI 审批模式下，命中白名单的简单命令无需审批即可执行。', textareaHtml(scope, 'tools.readonly_commands', 7, 'git status\ngit diff\nls', true), {})}
          </div></section>
          <section class="panel"><div class="panel-head"><h2>AI 审批</h2><span class="panel-note">主代理的审批模式在工作区页面的「设置」页签选择；子代理始终使用 AI 审批，不会交回用户</span></div><div class="panel-body">
            ${rowHtml(scope, 'policy.approval_model', '审批使用的模型', '留空使用当前模型。列表来自「模型」页面已配置的模型；审批模型只做允许或拒绝的裁决。', approvalModelHtml(scope), { controlClass: 'wide' })}
            ${rowHtml(scope, 'policy.approval_prompt', '审批判断规则', '默认放行：仅明确危险、恶意或不可逆的操作才拒绝，其余一律放行；AI 拒绝时主代理会转交给你确认（30 秒超时按拒绝处理）。', longTextHtml(scope, 'policy.approval_prompt', 12, ''), {})}
          </div></section>
          ${saveBarHtml(scope)}
        </div>`;
      }
      if (tab === 'subagents') {
        return `<div class="settings-stack">
          <section class="panel"><div class="panel-head"><h2>子代理</h2><span class="panel-note">子代理由主代理按任务创建，共享当前工作区；内置工具、MCP 与技能范围继承主代理，工具调用统一由 AI 审批</span></div><div class="panel-body">
            ${rowHtml(scope, 'subagents.max_per_session', '单会话并发上限', '一个会话最多同时运行多少个子代理。', numberHtml(scope, 'subagents.max_per_session', 'min="1" max="16"'), {})}
            ${rowHtml(scope, 'subagents.allowed_models', '允许使用的模型', '勾选子代理可以使用的模型；不勾选任何模型表示允许所有已配置模型。列表来自「模型」页面已配置的模型。', `<div class="model-multi-wrap"><div class="row-sub" id="allowed-models-summary">${esc(allowedModelsSummary(scope))}</div>${allowedModelsHtml(scope)}</div>`, { rowClass: 'is-col' })}
          </div></section>
          ${saveBarHtml(scope)}
        </div>`;
      }
      if (tab === 'storage') {
        return `<div class="settings-stack">
          <section class="panel"><div class="panel-head"><h2>存储与保留</h2></div><div class="panel-body">
            ${rowHtml(scope, 'storage.keep_llm_raw', '保留原始模型调用', '保存每次请求与响应的原始内容，用于审计与排查；关闭后只保留统计信息。', switchHtml(scope, 'storage.keep_llm_raw'))}
            ${rowHtml(scope, 'storage.llm_raw_max_bytes', '单条原始调用上限（字节）', '超过该大小的原始请求/响应不会被完整保存。', numberHtml(scope, 'storage.llm_raw_max_bytes', 'min="1024" step="1024"'), {})}
            ${rowHtml(scope, 'storage.retention_days', '历史保留天数', '0 表示永久保留；大于 0 时，超过天数的会话与调用记录会被清理。', numberHtml(scope, 'storage.retention_days', 'min="0"'), {})}
            ${rowHtml(scope, 'storage.shutdown_backup', '关闭时自动备份', '服务正常退出时在数据库目录写入 .bak 备份文件。', switchHtml(scope, 'storage.shutdown_backup'))}
          </div></section>
          <section class="panel"><div class="panel-head"><h2>手动备份</h2><span class="panel-note">备份文件保存在数据库所在目录，可通过下方链接下载</span></div><div class="panel-body">
            <div class="setting-row"><div class="setting-main"><div class="setting-label">创建备份</div><div class="setting-desc">同时备份会话数据库与配置文件。备份期间服务仍可正常使用。</div></div><div class="setting-control"><button type="button" class="btn primary" data-backup ${backingUp ? 'disabled' : ''}>${backingUp ? '<span class="spinner" style="width:13px;height:13px"></span> 正在备份…' : icon('save', 14) + ' 立即备份'}</button></div></div>
            ${backupResult ? `<div class="backup-result">
              <div class="backup-row"><div><div class="setting-label">会话数据库</div><code class="mono">${esc(backupResult.filename)}</code></div><div class="row-actions"><a class="btn ghost sm" href="/api/db/backup/${esc(backupResult.filename)}" download>${icon('download', 14)} 下载</a><button type="button" class="btn ghost sm" data-delete-backup="${esc(backupResult.filename)}">${icon('trash', 14)} 删除</button></div></div>
              <div class="backup-row"><div><div class="setting-label">配置数据库</div><code class="mono">${esc(backupResult.config_filename)}</code></div><div class="row-actions"><a class="btn ghost sm" href="/api/db/backup/${esc(backupResult.config_filename)}" download>${icon('download', 14)} 下载</a></div></div>
            </div>` : ''}
          </div></section>
          ${saveBarHtml(scope)}
        </div>`;
      }
      if (tab === 'security') {
        const hasPw = !!(view.config.web.password_hash);
        return `<div class="settings-stack">
          <section class="panel"><div class="panel-head"><h2>访问密码</h2><span class="badge ${hasPw ? 'pine' : 'brass'}">${hasPw ? '已启用' : '未设置'}</span></div><div class="panel-body">
            <div class="setting-row"><div class="setting-main"><div class="setting-label">${hasPw ? '更新访问密码' : '设置访问密码'}</div><div class="setting-desc">${hasPw ? '设置后所有浏览器都需要用新密码重新登录，当前会话也会失效。' : '设置后打开这个页面需要先输入密码；不设置时同一网络内可直接访问。'}</div></div><div class="setting-control" style="flex-direction:column;align-items:stretch;gap:8px">
              <input class="input" id="new-password" type="password" placeholder="输入新密码" autocomplete="new-password" style="min-width:220px">
              <div style="display:flex;gap:8px;justify-content:flex-end"><button type="button" class="btn primary sm" data-set-password ${pwBusy ? 'disabled' : ''}>${hasPw ? '更新密码' : '设置密码'}</button>${hasPw ? `<button type="button" class="btn ghost sm" data-clear-password ${pwBusy ? 'disabled' : ''}>清除密码</button>` : ''}</div>
            </div></div>
          </div></section>
          <section class="panel"><div class="panel-head"><h2>登录保护</h2></div><div class="panel-body">
            ${rowHtml(scope, 'web.login_max_attempts', '连续失败上限', '同一 IP 连续输错多少次后开始退避等待。', numberHtml(scope, 'web.login_max_attempts', 'min="1" max="50"'), {})}
            ${rowHtml(scope, 'web.login_backoff_ms', '退避基础时长（毫秒）', '每次失败后的等待时间按次数递增，单位毫秒。', numberHtml(scope, 'web.login_backoff_ms', 'min="0" step="100"'), {})}
            ${rowHtml(scope, 'web.login_blacklist_threshold', '永久封禁阈值（次）', '同一 IP 累计失败达到该次数后加入封禁名单，需要手动解除。', numberHtml(scope, 'web.login_blacklist_threshold', 'min="1" max="100"'), {})}
            ${rowHtml(scope, 'web.trusted_proxies', '可信反向代理', '每行一个 IP 或 CIDR。只有来自这些地址的请求才会采信 X-Forwarded-For。', textareaHtml(scope, 'web.trusted_proxies', 4, '127.0.0.1\n10.0.0.0/8', true), {})}
          </div></section>
          <section class="panel"><div class="panel-head"><h2>登录限制名单</h2><button type="button" class="btn ghost sm" data-reload-blacklist>${icon('refresh', 14)} 刷新</button></div>
            ${blacklistLoading ? loadingHtml('正在加载名单…') : (blacklist && blacklist.length ? `<div class="list-rows">${blacklist.map((b) => `<div class="row-item"><div class="row-icon">${icon('shield', 16)}</div><div class="row-main"><div class="row-title mono">${esc(b.ip)} <span class="badge red">${fmtNum(b.failures)} 次失败</span></div><div class="row-sub">最近尝试 ${esc(fmtRelative(b.last_attempt_at))} · 首次记录 ${esc(fmtDate(b.created_at))}</div></div><div class="row-actions"><button type="button" class="btn ghost sm" data-unblock="${esc(b.ip)}">解除封禁</button></div></div>`).join('')}</div><div class="panel-foot"><button type="button" class="btn ghost sm" data-clear-blacklist>清空名单</button></div>` : `<div class="panel-body"><div class="row-sub">${hasPw ? '当前没有被封禁的 IP。' : '设置访问密码后，登录保护才会生效。'}</div></div>`)}
          </section>
          <section class="panel"><div class="panel-head"><h2>诊断</h2><button type="button" class="btn ghost sm" data-run-diag ${(!hasPw || diagLoading) ? 'disabled' : ''}>${diagLoading ? '<span class="spinner" style="width:12px;height:12px"></span> 正在读取…' : icon('play', 13) + ' 读取诊断数据'}</button></div>
            <div class="panel-body">
              ${!hasPw ? `<div class="row-sub">诊断数据包含内部缓存与存储规模信息，需要先设置访问密码并登录后才能读取。</div>` : ''}
              ${diagError ? `<div class="error-block">${icon('alert', 16)}<div>${esc(diagError)}</div></div>` : ''}
              ${diag ? `<div class="diag-grid">${[
                ['版本', diag.version], ['数据库结构版本', diag.schema_version], ['会话数', fmtNum(diag.sessions)],
                ['孤儿子代理', fmtNum(diag.orphan_roles)], ['MCP 服务', fmtNum(diag.mcp_servers)], ['损坏消息', fmtNum(diag.bad_messages)],
                ['累计提示 tokens', fmtTokens(diag.prompt_tokens)], ['累计缓存 tokens', fmtTokens(diag.cached_tokens)],
                ['缓存命中率', (Number(diag.cache_hit_ratio || 0) * 100).toFixed(1) + '%'], ['缓存警告阈值', (Number(diag.cache_warn_ratio || 0) * 100).toFixed(0) + '%'],
                ['压缩边界未命中', fmtNum(diag.compact_boundary_misses)], ['压缩边界提示 tokens', fmtTokens(diag.compact_boundary_prompt_tokens)],
                ['保留原始调用', diag.keep_llm_raw ? '是' : '否'], ['历史保留天数', diag.retention_days === 0 ? '永久' : fmtNum(diag.retention_days) + ' 天'],
                ['监听非回环地址', diag.non_loopback ? '是' : '否'],
              ].map(([k, v]) => `<div class="diag-cell"><span>${esc(k)}</span><strong class="mono">${esc(String(v))}</strong></div>`).join('')}</div>` : ''}
            </div>
          </section>
          ${saveBarHtml(scope)}
        </div>`;
      }
      return '';
    }

    function renderAll() {
      if (!page()) return;
      if (loading) { el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载设置…')}</div></div>`; return; }
      if (loadError) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(loadError)}</div></div>`;
        const b = el.querySelector('[data-retry]'); if (b) b.addEventListener('click', boot);
        return;
      }
      const body = globalTabHtml();
      page().innerHTML = `${headHtml('设置', '所有更改只作用于当前实例。每个配置项都会标明它来自默认值还是全局设置。', '')}
        <div class="settings-layout">
          <nav class="settings-nav" aria-label="设置分类">${TABS.map((t) => `<button type="button" class="settings-tab ${t.id === tab ? 'is-active' : ''}" data-settings-tab="${t.id}">${icon(t.icon, 16)} ${esc(t.label)}${t.id === 'workspace' ? '' : (pendingCount('global') && t.id === tab ? '' : '')}</button>`).join('')}</nav>
          <div class="settings-content">
            <div class="login-error" id="settings-error" role="alert"></div>
            ${body}
          </div>
        </div>`;
      updateSaveBar();
      const cp = page().querySelector('#compact-prompt');
      if (cp) updateCompactCount();
    }

    function updateCompactCount() {
      const cp = page() && page().querySelector('#compact-prompt');
      const cnt = page() && page().querySelector('#compact-count');
      if (!cp || !cnt) return;
      const bytes = new TextEncoder().encode(cp.value).length;
      cnt.textContent = `当前 ${fmtNum(bytes)} 字节。`;
      const saveBtn = page().querySelector('[data-save-compact]');
      if (saveBtn) saveBtn.disabled = !compactDirty;
    }

    function setSettingsError(msg) {
      saveError = msg || '';
      updateSaveBar();
    }

    async function savePending() {
      const scope = tab === 'workspace' ? 'project' : 'global';
      const store = storeFor(scope);
      const keys = Object.keys(store);
      if (!keys.length) return;
      if (scope === 'project' && !projectId) { setSettingsError('请选择工作区。'); return; }
      setSettingsError('');
      const btn = page() && page().querySelector('[data-save-config]');
      if (btn) { btn.setAttribute('data-saving', '1'); updateSaveBar(); }
      const done = [];
      let failure = null;
      for (const key of keys) {
        const body = { scope, key, value: store[key] };
        if (scope === 'project') body.project_id = projectId;
        try {
          const res = await api('/config', { method: 'PATCH', body });
          done.push(key);
          if (scope === 'project') projectView = res; else view = res;
          delete store[key];
        } catch (err) {
          failure = err;
          break;
        }
      }
      if (disposed) return;
      if (btn) btn.removeAttribute('data-saving');
      if (failure) {
        const hint = failure.code === 'EMA_UNKNOWN_KEY' ? '配置项名称不被识别。' : (failure.message || '保存失败');
        saveError = `保存失败：${hint}`;
        toast(saveError, 'error');
        try {
          if (scope === 'project' && projectId) projectView = await api('/config?project_id=' + encodeURIComponent(projectId));
          else view = await api('/config');
        } catch (e) {}
      } else {
        toast('设置已保存', 'success');
        if (E.app && E.app.onConfigChanged) E.app.onConfigChanged();
      }
      renderAll();
    }

    function handleControl(target) {
      if (!target || !target.matches) return;
      if (target.id === 'mcp-explicit') {
        if (target.checked) {
          pendingProject['tools.mcp_servers'] = mcpServers.filter((s) => s.enabled).map((s) => s.name);
        } else {
          pendingProject['tools.mcp_servers'] = null;
        }
        renderAll();
        return;
      }
      const key = target.getAttribute('data-cfg-key');
      if (!key) return;
      const scope = target.getAttribute('data-cfg-scope') || 'global';
      const kind = target.getAttribute('data-kind');
      if (kind === 'switch') { markPending(scope, key, target.checked); return; }
      if (kind === 'number') {
        if (target.value.trim() === '') return;
        const n = Number(target.value);
        if (!Number.isFinite(n)) return;
        markPending(scope, key, key === 'model.temperature' || key === 'context.compact_at' || key === 'context.cache_warn_ratio' ? n : Math.round(n));
        return;
      }
      if (kind === 'text') { markPending(scope, key, target.value); return; }
      if (kind === 'text-null') { markPending(scope, key, target.value.trim() === '' ? null : target.value); return; }
      if (kind === 'lines') { markPending(scope, key, splitLines(target.value)); return; }
      if (kind === 'select') { markPending(scope, key, target.value); return; }
      if (kind === 'select-null') { markPending(scope, key, target.value === '__null__' ? null : target.value); return; }
      if (kind === 'checkbox-group') {
        const boxes = Array.from(page().querySelectorAll(`[data-cfg-key="${key}"][data-cfg-scope="${scope}"]`));
        markPending(scope, key, boxes.filter((b) => b.checked).map((b) => b.value));
        if (key === 'subagents.allowed_models') {
          const sum = page().querySelector('#allowed-models-summary');
          if (sum) sum.textContent = allowedModelsSummary(scope);
        }
      }
    }

    async function resetKey(scope, key) {
      const label = scope === 'project' ? '恢复继承' : '恢复默认';
      try {
        const qs = new URLSearchParams();
        qs.set('scope', scope);
        qs.set('key', key);
        if (scope === 'project') qs.set('project_id', projectId);
        const res = await api('/config?' + qs.toString(), { method: 'DELETE' });
        if (scope === 'project') { projectView = res; delete pendingProject[key]; }
        else { view = res; delete pendingGlobal[key]; }
        toast(scope === 'project' ? '已恢复继承全局值' : '已恢复默认值', 'success');
        renderAll();
        if (E.app && E.app.onConfigChanged) E.app.onConfigChanged();
      } catch (err) {
        toast(err.message || `${label}失败`, 'error');
      }
    }

    el.addEventListener('click', async (e) => {
      const tabBtn = e.target.closest('[data-settings-tab]');
      if (tabBtn) {
        const next = tabBtn.getAttribute('data-settings-tab');
        if (next === tab) return;
        tab = next;
        if (tab === 'workspace' && projectId && !projectView) await loadProjectView(projectId);
        renderAll();
        if (tab === 'security' && !blacklist && !blacklistLoading) loadBlacklist();
        return;
      }
      if (e.target.closest('[data-go-new-session]')) {
        openNewSession({});
        return;
      }
      if (e.target.closest('[data-discard-config]')) {
        const scope = tab === 'workspace' ? 'project' : 'global';
        const store = storeFor(scope);
        Object.keys(store).forEach((k) => delete store[k]);
        setSettingsError('');
        renderAll();
        return;
      }
      if (e.target.closest('[data-save-config]')) { savePending(); return; }
      const resetBtn = e.target.closest('[data-reset-key]');
      if (resetBtn) { resetKey(resetBtn.getAttribute('data-reset-scope'), resetBtn.getAttribute('data-reset-key')); return; }
      const modeCard = e.target.closest('[data-policy-mode]');
      if (modeCard) {
        const mode = modeCard.getAttribute('data-policy-mode');
        pendingProject['policy.mode'] = mode;
        renderAll();
        return;
      }
      if (e.target.closest('[data-save-compact]')) {
        const cp = page().querySelector('#compact-prompt');
        if (!cp) return;
        const summary = cp.value.trim();
        if (!summary) { toast('压缩提示词不能为空。', 'error'); return; }
        try {
          const res = await api('/compact/prompts', { method: 'PATCH', body: { summary } });
          compact = res; compactDirty = false;
          toast('压缩提示词已保存', 'success');
          renderAll();
        } catch (err) { toast(err.message || '保存失败', 'error'); }
        return;
      }
      if (e.target.closest('[data-reset-compact]')) {
        const ok = await confirmDialog({ title: '恢复内置压缩提示词？', message: '自定义的摘要提示词会被丢弃，压缩时重新使用内置提示词。', confirmLabel: '恢复内置', danger: true });
        if (!ok) return;
        try {
          const res = await api('/compact/prompts', { method: 'DELETE' });
          compact = res; compactDirty = false;
          toast('已恢复内置压缩提示词', 'success');
          renderAll();
        } catch (err) { toast(err.message || '恢复失败', 'error'); }
        return;
      }
      if (e.target.closest('[data-backup]')) {
        if (backingUp) return;
        backingUp = true; renderAll();
        try {
          const res = await api('/db/backup', { method: 'POST' });
          backupResult = res;
          toast('备份已创建', 'success');
        } catch (err) { toast(err.message || '备份失败', 'error'); }
        backingUp = false; renderAll();
        return;
      }
      const delBackup = e.target.closest('[data-delete-backup]');
      if (delBackup) {
        const name = delBackup.getAttribute('data-delete-backup');
        const ok = await confirmDialog({ title: '删除这份备份？', message: `备份文件 ${name} 及其配套的配置备份会从磁盘删除。`, confirmLabel: '删除备份', danger: true });
        if (!ok) return;
        try {
          await api('/db/backup/' + encodeURIComponent(name), { method: 'DELETE' });
          backupResult = null;
          toast('备份已删除', 'success');
          renderAll();
        } catch (err) { toast(err.message || '删除失败', 'error'); }
        return;
      }
      if (e.target.closest('[data-set-password]')) {
        const input = page().querySelector('#new-password');
        const pw = input ? input.value : '';
        if (!pw) { toast('请输入新的访问密码。', 'error'); if (input) input.focus(); return; }
        pwBusy = true; renderAll();
        try {
          const res = await api('/auth/password', { method: 'POST', body: { password: pw } });
          view = res;
          toast('访问密码已更新，请使用新密码重新登录', 'success');
          pwBusy = false;
          if (E.app && E.app.recheckAuth) E.app.recheckAuth(); else renderAll();
        } catch (err) {
          pwBusy = false; renderAll();
          toast(err.message || '设置密码失败', 'error');
        }
        return;
      }
      if (e.target.closest('[data-clear-password]')) {
        const ok = await confirmDialog({ title: '清除访问密码？', message: '清除后，任何能访问这个地址的人都可以直接打开 EMA 并执行操作。', confirmLabel: '清除密码', danger: true });
        if (!ok) return;
        pwBusy = true; renderAll();
        try {
          const res = await api('/auth/password', { method: 'DELETE' });
          view = res;
          toast('访问密码已清除', 'success');
          pwBusy = false;
          if (E.app && E.app.recheckAuth) E.app.recheckAuth(); else renderAll();
        } catch (err) {
          pwBusy = false; renderAll();
          toast(err.message || '清除密码失败', 'error');
        }
        return;
      }
      if (e.target.closest('[data-reload-blacklist]')) { loadBlacklist(); return; }
      const unblock = e.target.closest('[data-unblock]');
      if (unblock) {
        const ip = unblock.getAttribute('data-unblock');
        try {
          await api('/auth/blacklist/' + encodeURIComponent(ip), { method: 'DELETE' });
          toast(`已解除 ${ip} 的封禁`, 'success');
          loadBlacklist();
        } catch (err) { toast(err.message || '解除失败', 'error'); }
        return;
      }
      if (e.target.closest('[data-clear-blacklist]')) {
        const ok = await confirmDialog({ title: '清空登录限制名单？', message: '名单中的 IP 会立即恢复登录尝试。', confirmLabel: '清空名单', danger: true });
        if (!ok) return;
        try {
          await api('/auth/blacklist', { method: 'DELETE' });
          toast('名单已清空', 'success');
          loadBlacklist();
        } catch (err) { toast(err.message || '清空失败', 'error'); }
        return;
      }
      if (e.target.closest('[data-run-diag]')) {
        if (diagLoading) return;
        diagLoading = true; diagError = null; renderAll();
        try {
          diag = await api('/diagnostics');
        } catch (err) {
          diagError = err.code === 'EMA_UNAUTHENTICATED' ? '诊断需要先设置访问密码并重新登录。' : (err.message || '读取诊断失败');
        }
        diagLoading = false; renderAll();
      }
    });

    el.addEventListener('input', (e) => {
      const t = e.target;
      if (t.id === 'compact-prompt') {
        compactDirty = true;
        updateCompactCount();
        return;
      }
      const kind = t.getAttribute && t.getAttribute('data-kind');
      if (kind && ['number', 'text', 'text-null', 'lines', 'select', 'select-null'].includes(kind)) handleControl(t);
    });
    el.addEventListener('change', (e) => {
      const t = e.target;
      if (t.id === 'ws-project-select') {
        switchProject(t.value);
        return;
      }
      if (t.id === 'mcp-explicit') { handleControl(t); return; }
      const kind = t.getAttribute && t.getAttribute('data-kind');
      if (kind && ['switch', 'checkbox-group', 'select', 'select-null'].includes(kind)) handleControl(t);
    });

    async function switchProject(next) {
      if (next === projectId) return;
      if (pendingCount('project')) {
        const ok = await confirmDialog({ title: '放弃未保存的工作区更改？', message: '切换工作区会丢弃当前工作区尚未保存的设置。', confirmLabel: '放弃更改', danger: true });
        if (!ok) { renderAll(); return; }
      }
      projectId = next;
      pendingProject = {};
      saveError = '';
      await loadProjectView(projectId);
      if (!disposed) renderAll();
    }
    await boot();
    return () => { disposed = true; };
  }

  // ---------- schedules ----------
  const SCHED_EFFORTS = [
    { value: '', label: '默认（跟随配置）' },
    { value: 'low', label: '低' },
    { value: 'medium', label: '中' },
    { value: 'high', label: '高' },
  ];
  const SCHED_DOW = ['周日', '周一', '周二', '周三', '周四', '周五', '周六'];
  function schedParseMs(v) {
    if (v == null || v === '') return null;
    const raw = typeof v === 'number' ? v : new Date(v).getTime();
    if (!isFinite(raw) || isNaN(raw)) return null;
    return raw < 1e12 ? raw * 1000 : raw;
  }
  // Beijing time (UTC+8) helpers independent of the browser timezone.
  function schedBj(ms) {
    const d = new Date(ms + 8 * 3600 * 1000);
    return {
      y: d.getUTCFullYear(), mo: d.getUTCMonth() + 1, d: d.getUTCDate(),
      h: d.getUTCHours(), mi: d.getUTCMinutes(), dow: SCHED_DOW[d.getUTCDay()],
    };
  }
  function schedFmtTime(ms) {
    if (ms == null) return '—';
    const b = schedBj(ms);
    return String(b.h).padStart(2, '0') + ':' + String(b.mi).padStart(2, '0');
  }
  function schedFmtDateLong(ms) {
    if (ms == null) return '';
    const b = schedBj(ms);
    return b.mo + ' 月 ' + b.d + ' 日 ' + b.dow;
  }
  function schedCountdown(ms, now) {
    const diff = ms - (now == null ? Date.now() : now);
    if (diff <= 0) return '即将触发';
    const min = Math.floor(diff / 60000);
    if (min < 1) return '还有不到 1 分钟';
    const days = Math.floor(min / 1440);
    const hours = Math.floor((min % 1440) / 60);
    const mins = min % 60;
    if (days > 0) return hours > 0 ? `还有 ${days} 天 ${hours} 小时` : `还有 ${days} 天`;
    if (hours > 0) return `还有 ${hours} 小时 ${mins} 分`;
    return `还有 ${mins} 分`;
  }
  function schedFmtDate(v) {
    const t = schedParseMs(v);
    if (t == null) return '—';
    const b = schedBj(t);
    const pad = (x) => String(x).padStart(2, '0');
    return b.y + '-' + pad(b.mo) + '-' + pad(b.d) + ' ' + pad(b.h) + ':' + pad(b.mi);
  }
  const SCHED_RUN_STATUS = {
    running: { label: '运行中', cls: 'brass' },
    done: { label: '完成', cls: 'pine' },
    error: { label: '失败', cls: 'red' },
    canceled: { label: '已取消', cls: 'outline' },
  };
  function schedEffortLabel(v) {
    const f = SCHED_EFFORTS.find((e) => e.value === (v || ''));
    return f ? f.label : (v || '默认');
  }
  function schedRunBadge(status) {
    const meta = SCHED_RUN_STATUS[status] || { label: status || '未知', cls: '' };
    return `<span class="badge ${meta.cls}">${esc(meta.label)}</span>`;
  }
  function schedModelText(s) {
    if (!s || (!s.model_provider && !s.model)) return '默认模型';
    let out = [s.model_provider, s.model].filter(Boolean).join(' / ');
    if (s.reasoning_effort) out += ' · 推理 ' + schedEffortLabel(s.reasoning_effort);
    return out;
  }

  async function mountSchedules(el, ctx) {
    let disposed = false;
    let schedules = [];
    let projects = [];
    let config = null;
    let loading = true;
    let loadError = null;
    const pending = new Set();
    let editorModal = null;
    let runsModal = null;
    let runsModalId = null;
    let runsLoading = false;
    let tickTimer = null;
    const page = () => el.querySelector('.page');

    function projectMap() {
      const map = new Map();
      (projects || []).forEach((entry) => {
        const p = entry && entry.project ? entry.project : entry;
        if (p && p.id) map.set(p.id, p);
      });
      return map;
    }
    // Models configured on the 模型 page, grouped by provider, read from the
    // same /config view the settings page uses.
    function schedCatalog() {
      const out = [];
      const m = config && config.config ? config.config.model : null;
      const providers = (m && m.providers) || {};
      Object.keys(providers).forEach((pid) => {
        const p = providers[pid] || {};
        const models = Array.isArray(p.models) ? p.models.filter((x) => typeof x === 'string' && x.trim()) : [];
        if (models.length) out.push({ id: pid, name: p.name || pid, models });
      });
      if (!out.length && m && typeof m.model === 'string' && m.model.trim()) {
        out.push({ id: m.provider || '', name: m.provider || '当前模型', models: [m.model] });
      }
      return out;
    }

    function stopTicker() {
      if (tickTimer) { clearInterval(tickTimer); tickTimer = null; }
    }
    function nextCronTask() {
      let best = null;
      let bestMs = null;
      schedules.forEach((s) => {
        if (!s.enabled || s.trigger_kind !== 'cron') return;
        const ms = schedParseMs(s.next_run_at);
        if (ms == null) return;
        if (bestMs == null || ms < bestMs) { best = s; bestMs = ms; }
      });
      return best ? { task: best, ms: bestMs } : null;
    }
    function tick() {
      if (disposed) { stopTicker(); return; }
      const board = el.querySelector('[data-sched-board]');
      if (!board) { stopTicker(); return; }
      const now = Date.now();
      const next = nextCronTask();
      if (next && next.ms <= now) { stopTicker(); load(); return; }
      const countEl = board.querySelector('[data-sched-next-count]');
      if (countEl && next) countEl.textContent = schedCountdown(next.ms, now);
      const nowEl = board.querySelector('[data-sched-ribbon-now]');
      if (nowEl) nowEl.textContent = schedFmtTime(now);
    }
    function startTicker() {
      stopTicker();
      if (disposed) return;
      if (!el.querySelector('[data-sched-board]')) return;
      tickTimer = setInterval(tick, 30000);
    }

    async function load() {
      if (!page()) el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载定时任务…')}</div></div>`;
      try {
        const res = await Promise.all([
          api('/schedules'),
          api('/projects').catch(() => []),
          api('/config').catch(() => null),
        ]);
        if (disposed) return;
        const raw = res[0];
        schedules = Array.isArray(raw) ? raw : (raw && Array.isArray(raw.schedules) ? raw.schedules : []);
        projects = Array.isArray(res[1]) ? res[1] : [];
        config = res[2];
        loading = false;
        loadError = null;
      } catch (err) {
        if (disposed) return;
        loading = false;
        loadError = err;
      }
      renderAll();
    }

    function boardHtml(now) {
      const enabledCron = schedules
        .filter((s) => s.enabled && s.trigger_kind === 'cron' && schedParseMs(s.next_run_at) != null)
        .sort((a, b) => schedParseMs(a.next_run_at) - schedParseMs(b.next_run_at));
      const enabledHooks = schedules.filter((s) => s.enabled && s.trigger_kind === 'webhook');
      const running = schedules.filter((s) => s.running).length;
      let time = '—';
      let date = '没有待触发的任务';
      let name = '';
      let count = '';
      if (enabledCron.length) {
        const next = enabledCron[0];
        const ms = schedParseMs(next.next_run_at);
        time = schedFmtTime(ms);
        date = schedFmtDateLong(ms);
        name = next.name || '未命名任务';
        count = schedCountdown(ms, now);
      } else if (enabledHooks.length) {
        time = fmtNum(enabledHooks.length);
        date = '个外部事件任务已就绪';
        count = '等待外部事件推送';
      }
      const ticks = enabledCron.map((s) => {
        const ms = schedParseMs(s.next_run_at);
        const pos = Math.max(0, Math.min(1, (ms - now) / 86400000)) * 100;
        const hm = schedFmtTime(ms);
        const nm = s.name || '未命名任务';
        return `<span class="sched-tick${pos > 88 ? ' is-edge' : ''}" style="left:${pos.toFixed(2)}%" title="${esc(nm)} · ${esc(hm)}"><span class="sched-tick-dot"></span><span class="sched-tick-label">${esc(hm)}</span></span>`;
      }).join('');
      const nowText = schedFmtTime(now);
      return `<section class="sched-board" data-sched-board>
        <div class="sched-board-left">
          <div class="sched-board-label">${icon('clock', 14)} 下一次触发</div>
          <div class="sched-next-time" data-sched-next-time>${esc(time)}</div>
          <div class="sched-next-meta"><span data-sched-next-date>${esc(date)}</span><span class="sched-next-task" data-sched-next-name>${esc(name)}</span></div>
          <div class="sched-next-count" data-sched-next-count>${esc(count)}</div>
        </div>
        <div class="sched-ribbon">
          <div class="sched-ribbon-head">
            <span class="sched-ribbon-title">未来 24 小时 · 北京时间</span>
            ${running ? `<span class="sched-board-live"><span class="session-dot"></span>${esc(fmtNum(running))} 个正在运行</span>` : ''}
          </div>
          <div class="sched-ribbon-track">
            <span class="sched-ribbon-now"><span class="sched-ribbon-now-label" data-sched-ribbon-now>${esc(nowText)}</span></span>
            ${ticks}
          </div>
          <div class="sched-ribbon-foot"><span class="sched-legend-dot"></span><span>黄铜刻度 = 已启用任务的下次触发时间（北京时间）</span></div>
        </div>
      </section>`;
    }

    function rowHtml(s, pm) {
      const proj = pm.get(s.project_id);
      const projLabel = proj ? (basename(proj.root) || proj.root) : (s.cwd ? basename(s.cwd) : (s.project_id || '—'));
      const projPath = proj ? proj.root : (s.cwd || '');
      const busy = pending.has(s.id) || !!s.running;
      const isWebhook = s.trigger_kind === 'webhook';
      const lastStatus = s.running ? 'running' : s.last_status;
      let whenHtml;
      if (!isWebhook) {
        const ms = schedParseMs(s.next_run_at);
        let timeText = '—';
        let subText = '';
        if (!s.enabled) subText = '已停用';
        else if (ms == null) subText = '未排期';
        else { timeText = schedFmtTime(ms); subText = schedFmtDateLong(ms); }
        whenHtml = `<div class="sched-when-time">${esc(timeText)}</div><div class="sched-when-sub">${esc(subText)}</div>`;
      } else {
        whenHtml = `<div class="sched-when-icon">${icon('globe', 16)}</div><div class="sched-when-sub">外部事件</div>`;
      }
      let triggerHtml;
      if (!isWebhook) {
        triggerHtml = `<code class="sched-code">${esc(s.cron_expr || '')}</code><span class="sched-trigger-note">北京时间</span>`;
      } else {
        triggerHtml = `<code class="sched-code is-block">POST /api/hooks/event</code>
          <div class="sched-trigger-desc">type：<code>${esc(s.event_type || '')}</code> · 等待外部程序推送</div>`;
      }
      const lastText = s.last_run_at
        ? `${schedFmtDate(s.last_run_at)}（${fmtRelative(s.last_run_at)}）`
        : '尚未运行';
      const metaHtml = [
        `<span class="sched-meta-item" title="${esc(projPath || '')}">${icon('folder', 13)} ${esc(projLabel)}</span>`,
        projPath ? `<span class="sched-path mono">${esc(projPath)}</span>` : '',
        `<span class="sched-meta-item mono">${esc(schedModelText(s))}</span>`,
        `<span class="sched-meta-item">${esc(fmtNum((s.messages || []).length))} 条消息</span>`,
        `<span class="sched-meta-item">上次运行 ${esc(lastText)}</span>`,
        lastStatus ? schedRunBadge(lastStatus) : '',
        s.last_session_id ? `<a class="sched-session-link" href="#/chat/${encodeURIComponent(s.last_session_id)}">${icon('chat', 13)} 最近会话</a>` : '',
      ].filter(Boolean).join('');
      return `<div class="sched-row ${s.enabled ? 'is-enabled' : 'is-disabled'}${s.running ? ' is-running' : ''}" data-schedule-row="${esc(s.id)}">
        <div class="sched-row-when">${whenHtml}</div>
        <div class="sched-row-main">
          <div class="sched-row-title">
            <span class="sched-row-name">${esc(s.name || '未命名任务')}</span>
            <span class="badge ${s.enabled ? 'pine' : ''}">${s.enabled ? '已启用' : '已停用'}</span>
            ${s.running ? '<span class="badge brass">运行中</span>' : ''}
          </div>
          <div class="sched-row-trigger">${triggerHtml}</div>
          <div class="sched-row-meta">${metaHtml}</div>
          ${s.last_error ? `<div class="sched-row-error">${icon('alert', 14)}<span>${esc(s.last_error)}</span></div>` : ''}
        </div>
        <div class="sched-row-actions">
          <button type="button" class="btn ghost sm" data-toggle="${esc(s.id)}" ${pending.has(s.id) ? 'disabled' : ''} aria-label="${s.enabled ? '停用任务' : '启用任务'}" title="${s.enabled ? '停用任务' : '启用任务'}">${s.enabled ? '停用' : '启用'}</button>
          <button type="button" class="btn ghost sm" data-run="${esc(s.id)}" ${busy ? 'disabled' : ''} aria-label="立即运行" title="立即运行">${icon('play', 13)} 立即运行</button>
          <button type="button" class="btn ghost sm" data-edit="${esc(s.id)}" aria-label="编辑" title="编辑">${icon('edit', 13)} 编辑</button>
          <button type="button" class="btn ghost sm" data-runs="${esc(s.id)}" aria-label="运行记录" title="运行记录">${icon('list', 13)} 运行记录</button>
          <button type="button" class="icon-btn sm" data-del="${esc(s.id)}" aria-label="删除定时任务" title="删除定时任务">${icon('trash', 15)}</button>
        </div>
      </div>`;
    }

    function sectionHtml(kind, title, list, emptyText, pm) {
      const onCount = list.filter((s) => s.enabled).length;
      return `<section class="sched-section" data-sched-section="${kind}">
        <div class="sched-section-head"><h2>${esc(title)}</h2><span class="sched-section-count">${esc(fmtNum(list.length))} 个任务 · ${esc(fmtNum(onCount))} 个已启用</span></div>
        ${list.length ? `<div class="sched-ledger">${list.map((s) => rowHtml(s, pm)).join('')}</div>` : `<div class="sched-section-empty">${esc(emptyText)}</div>`}
      </section>`;
    }

    function renderAll() {
      stopTicker();
      if (!page()) return;
      if (loading) { el.innerHTML = `<div class="page-scroll"><div class="page">${loadingHtml('正在加载定时任务…')}</div></div>`; return; }
      if (loadError) {
        el.innerHTML = `<div class="page-scroll"><div class="page">${errorHtml(loadError)}</div></div>`;
        const b = el.querySelector('[data-retry]');
        if (b) b.addEventListener('click', load);
        return;
      }
      const pg = page();
      const pm = projectMap();
      const now = Date.now();
      const hasAny = schedules.length > 0;
      const cronList = schedules.filter((s) => s.trigger_kind !== 'webhook');
      const hookList = schedules.filter((s) => s.trigger_kind === 'webhook');
      pg.classList.add('sched-page');
      pg.innerHTML = `${headHtml('定时', '按北京时间 cron 或外部 HTTP 事件，在工作区里新建会话，并逐条发送消息：每条等 AI 执行完再发下一条。',
        `<button type="button" class="btn ghost" data-refresh-schedules aria-label="刷新" title="刷新">${icon('refresh', 14)} 刷新</button>
         <button type="button" class="btn primary" data-add-schedule>${icon('plus', 15)} 新建定时任务</button>`)}
        ${hasAny
          ? boardHtml(now)
            + sectionHtml('cron', '按时钟触发', cronList, '还没有 cron 定时任务。', pm)
            + sectionHtml('webhook', '外部事件入口', hookList, '还没有外部事件任务。', pm)
          : `<div class="sched-empty-sheet">${emptyHtml('clock', '还没有定时任务', '创建一个定时任务，让 EMA 按 cron 时间或外部 HTTP 事件自动在工作区里新建会话，并逐条引导对话：每条消息等 AI 执行完再发下一条。', `<button class="btn primary" data-add-schedule>${icon('plus', 15)} 新建定时任务</button>`)}</div>`}`;
      startTicker();
    }

    function runRow(r) {
      const dur = r.ended_at != null && r.started_at != null
        ? fmtDuration(Math.max(0, r.ended_at - r.started_at))
        : (r.status === 'running' ? '进行中' : '—');
      const trigger = r.trigger === 'manual' ? '手动触发'
        : (r.trigger === 'webhook' ? '外部事件' : (r.trigger === 'command' ? '外部事件（旧记录）' : 'Cron'));
      const link = r.session_id
        ? `<a class="btn ghost sm" href="#/chat/${encodeURIComponent(r.session_id)}">${icon('chat', 13)} 查看会话</a>`
        : '';
      return `<div class="sched-run">
        <div class="sched-run-when">
          <span class="sched-run-time">${esc(schedFmtDate(r.started_at))}</span>
          <span class="sched-run-rel">${esc(fmtRelative(r.started_at))}</span>
        </div>
        <div class="sched-run-main">
          <div class="sched-run-head">${schedRunBadge(r.status)}<span class="row-sub">${esc(trigger)} · 耗时 ${esc(dur)}</span></div>
          ${r.detail ? `<div class="sched-run-detail">${esc(r.detail)}</div>` : ''}
          ${r.error ? `<div class="sched-run-error">${icon('alert', 13)}<span>${esc(r.error)}</span></div>` : ''}
        </div>
        <div class="sched-run-link">${link}</div>
      </div>`;
    }

    async function loadRuns() {
      const id = runsModalId;
      if (!id || !runsModal || runsLoading) return;
      const body = runsModal.$('[data-runs-body]');
      if (!body) return;
      runsLoading = true;
      try {
        const raw = await api('/schedules/' + encodeURIComponent(id) + '/runs?limit=50');
        if (disposed || runsModalId !== id) return;
        const runs = Array.isArray(raw) ? raw : (raw && Array.isArray(raw.runs) ? raw.runs : []);
        body.innerHTML = runs.length
          ? `<div class="sched-runs">${runs.map(runRow).join('')}</div>`
          : emptyHtml('list', '还没有运行记录', '任务触发后，这里会显示每次运行的时间、状态与结果。');
      } catch (err) {
        if (disposed || runsModalId !== id) return;
        body.innerHTML = errorHtml(err, '重试');
        const b = body.querySelector('[data-retry]');
        if (b) b.addEventListener('click', loadRuns);
      } finally {
        runsLoading = false;
      }
    }

    function openRuns(s) {
      if (runsModal) { try { runsModal.close(); } catch (e) {} runsModal = null; runsModalId = null; }
      runsModalId = s.id;
      let modal;
      modal = openModal({
        label: '运行记录',
        size: 'lg',
        html: `<div class="modal-head"><h2 class="modal-title">运行记录 · ${esc(s.name || '未命名任务')}</h2>
          <p class="modal-desc">最近 50 次运行，新的在前。手动运行与定时触发都会记录在这里。</p></div>
          <div class="modal-body sched-runs-body" data-runs-body>${loadingHtml('正在加载运行记录…')}</div>
          <div class="modal-foot"><button type="button" class="btn ghost" data-runs-close>关闭</button>
            <button type="button" class="btn primary" data-runs-refresh>${icon('refresh', 14)} 刷新</button></div>`,
        onMount(m) {
          m.$('[data-runs-close]').addEventListener('click', () => m.close());
          m.$('[data-runs-refresh]').addEventListener('click', () => loadRuns());
        },
        onClose() { if (runsModal === modal) { runsModal = null; runsModalId = null; } },
      });
      runsModal = modal;
      loadRuns();
    }

    function openEditor(existing) {
      if (editorModal) {
        const nameInput = editorModal.$('input[name="name"]');
        if (nameInput) { try { nameInput.focus(); } catch (e) {} }
        return;
      }
      const isEdit = !!existing;
      const s = existing || {
        name: '', enabled: true, project_id: '', trigger_kind: 'cron', cron_expr: '0 9 * * *',
        event_type: '', webhook_secret: '', model_provider: '', model: '',
        reasoning_effort: '', messages: [{ role: 'user', content: '' }],
      };
      const pm = projectMap();
      const catalog = schedCatalog();
      let projectOpts = '<option value="">选择工作区</option>';
      Array.from(pm.values()).forEach((p) => {
        projectOpts += `<option value="${esc(p.id)}" ${p.id === s.project_id ? 'selected' : ''}>${esc(basename(p.root) || p.root)} · ${esc(p.root)}</option>`;
      });
      if (s.project_id && !pm.has(s.project_id)) {
        projectOpts += `<option value="${esc(s.project_id)}" selected>${esc(s.project_id)}（不在工作区列表中）</option>`;
      }
      let providerOpts = '<option value="">使用默认模型</option>';
      catalog.forEach((p) => {
        providerOpts += `<option value="${esc(p.id)}" ${p.id === s.model_provider ? 'selected' : ''}>${esc(p.name || p.id)}</option>`;
      });
      if (s.model_provider && !catalog.some((p) => p.id === s.model_provider)) {
        providerOpts += `<option value="${esc(s.model_provider)}" selected>${esc(s.model_provider)}（不在模型配置中）</option>`;
      }
      const effortOpts = SCHED_EFFORTS.map((o) => `<option value="${esc(o.value)}" ${(s.reasoning_effort || '') === o.value ? 'selected' : ''}>${esc(o.label)}</option>`).join('');
      let msgs = Array.isArray(s.messages) && s.messages.length
        ? s.messages.map((m) => ({ content: (m && m.content) || '' }))
        : [{ content: '' }];
      let trigger = s.trigger_kind === 'webhook' ? 'webhook' : 'cron';
      let rotateSecret = false;
      let currentProvider = s.model_provider || '';
      let currentModel = s.model || '';

      function modelOptionsHtml(provider, selected) {
        if (!provider) return '<option value="">使用默认模型</option>';
        const cat = catalog.find((p) => p.id === provider);
        const models = cat ? cat.models.slice() : [];
        if (selected && !models.includes(selected)) models.push(selected);
        if (!models.length) return '<option value="">该提供方没有已配置的模型</option>';
        return models.map((m) => `<option value="${esc(m)}" ${m === selected ? 'selected' : ''}>${esc(m)}</option>`).join('');
      }

      function msgRowHtml(m, i, total) {
        return `<div class="sched-msg" data-msg-row="${i}">
          <div class="sched-msg-side">
            <span class="sched-msg-index">${String(i + 1).padStart(2, '0')}</span>
            <div class="sched-msg-tools">
              <button type="button" class="icon-btn sm" data-msg-up="${i}" ${i === 0 ? 'disabled' : ''} title="上移" aria-label="上移">${icon('arrowUp', 14)}</button>
              <button type="button" class="icon-btn sm" data-msg-down="${i}" ${i === total - 1 ? 'disabled' : ''} title="下移" aria-label="下移">${icon('arrowDown', 14)}</button>
              <button type="button" class="icon-btn sm" data-msg-del="${i}" title="删除" aria-label="删除消息" ${total <= 1 ? 'disabled' : ''}>${icon('trash', 14)}</button>
            </div>
          </div>
          <textarea class="textarea sched-msg-content" rows="2" data-msg-content="${i}" placeholder="发送给模型的消息内容" spellcheck="false">${esc(m.content)}</textarea>
        </div>`;
      }
      function messagesHtml() {
        return msgs.map((m, i) => msgRowHtml(m, i, msgs.length)).join('');
      }

      let modal;
      modal = openModal({
        label: isEdit ? '编辑定时任务' : '新建定时任务',
        size: 'lg',
        dismissable: false,
        html: `<form class="modal-form" id="sched-form" novalidate>
          <div class="modal-head"><h2 class="modal-title">${isEdit ? '编辑定时任务' : '新建定时任务'}</h2>
            <p class="modal-desc">到点后会在所选工作区新建会话，并按顺序逐条发送下面的消息：每条等 AI 执行完成后才发下一条。</p></div>
          <div class="modal-body">
            <label class="field"><span class="field-label">名称</span>
              <input class="input" name="name" value="${esc(s.name || '')}" placeholder="例如 每日站会纪要" autocomplete="off">
            </label>
            <label class="field"><span class="field-label">工作区</span>
              <select class="select" name="project_id">${projectOpts}</select>
              <span class="field-hint">${pm.size ? '触发后在这个工作区里新建会话，逐条发送消息。' : '还没有工作区，请先在「工作区」页面添加一个目录。'}</span>
            </label>
            <div class="field"><span class="field-label">触发方式</span>
              <div class="seg-control" data-trigger-seg>
                <button type="button" data-trigger="cron">Cron（北京时间）</button>
                <button type="button" data-trigger="webhook">外部事件（HTTP）</button>
              </div>
            </div>
            <div data-pane="cron">
              <label class="field"><span class="field-label">Cron 表达式</span>
                <input class="input mono" name="cron_expr" value="${esc(s.cron_expr || '')}" placeholder="0 9 * * *" autocomplete="off" spellcheck="false">
                <span class="field-hint">5 段，空格分隔：分 时 日 月 星期，按北京时间（UTC+8）。常用：<code>0 9 * * *</code> 每天 09:00；<code>*/15 * * * *</code> 每 15 分钟；<code>30 8 * * 1-5</code> 工作日 08:30。</span>
              </label>
              <div class="sched-cron-presets" aria-label="常用 cron 示例">
                <button type="button" class="sched-preset" data-cron-preset="0 9 * * *">0 9 * * *</button>
                <button type="button" class="sched-preset" data-cron-preset="*/15 * * * *">*/15 * * * *</button>
                <button type="button" class="sched-preset" data-cron-preset="30 8 * * 1-5">30 8 * * 1-5</button>
              </div>
            </div>
            <div data-pane="webhook" hidden>
              <label class="field"><span class="field-label">外部事件 type</span>
                <input class="input mono" name="event_type" value="${esc(s.event_type || '')}" placeholder="deploy.done" autocomplete="off" spellcheck="false">
                <span class="field-hint">外部程序向 <code>POST /api/hooks/event</code> 发送 JSON，其中 <code>type</code> 字段等于这个值就会触发本任务（仅字母、数字、-、_、.，最长 64 个字符）。</span>
              </label>
              <div class="field" data-secret-box>
                <span class="field-label">外部事件密钥</span>
                ${s.webhook_secret ? `<div class="sched-secret-row">
                  <input class="input mono sched-secret-input" readonly value="${esc(s.webhook_secret)}" aria-label="外部事件密钥">
                  <button type="button" class="btn ghost sm" data-copy-secret>${icon('copy', 13)} 复制密钥</button>
                  <button type="button" class="btn ghost sm" data-rotate-secret>${icon('refresh', 13)} 重置密钥</button>
                </div>
                <div class="sched-rotate-note" data-rotate-note hidden>保存后将生成新密钥，旧密钥立即失效</div>` : `<span class="field-hint">创建后自动生成密钥；保存后可在编辑页复制。</span>`}
              </div>
              <div class="field"><span class="field-label">调用示例</span>
                <pre class="sched-hook-example">curl -X POST http://127.0.0.1:3000/api/hooks/event \
  -H 'Content-Type: application/json' \
  -H 'X-EMA-Secret: &lt;密钥&gt;' \
  -d '{"type":"${esc(s.event_type || 'deploy.done')}","msg":"构建成功"}'</pre>
              </div>
            </div>
            <div class="field"><span class="field-label">模型</span>
              <div class="form-row">
                <label class="field"><span class="field-label">提供方</span>
                  <select class="select" name="model_provider">${providerOpts}</select>
                </label>
                <label class="field"><span class="field-label">模型</span>
                  <select class="select" name="model">${modelOptionsHtml(currentProvider, currentModel)}</select>
                </label>
              </div>
              <span class="field-hint">留空表示使用配置的默认模型。</span>
            </div>
            <label class="field"><span class="field-label">推理强度</span>
              <select class="select" name="reasoning_effort">${effortOpts}</select>
            </label>
            <div class="field"><div class="sched-msg-head"><span class="field-label">对话消息（逐条引导）</span>
                <div class="row-actions">
                  <button type="button" class="btn ghost sm" data-msg-sample>${icon('spark', 13)} 插入示例</button>
                  <button type="button" class="btn ghost sm" data-msg-add>${icon('plus', 13)} 添加消息</button>
                </div></div>
              <div class="sched-msgs" data-msgs>${messagesHtml()}</div>
              <span class="field-hint">按顺序逐条发送：每条等 AI 执行完成后才发下一条；至少一条消息。外部事件触发时，消息里的 <code>{{msg}}</code> 会替换为推送的 msg 字段（cron 与手动触发时为空）。</span>
            </div>
            <div class="login-error" id="sched-error" role="alert"></div>
          </div>
          <div class="modal-foot"><button type="button" class="btn ghost" data-act="cancel">取消</button>
            <button type="submit" class="btn primary">${isEdit ? '保存更改' : '创建定时任务'}</button></div>
        </form>`,
        onMount(m) {
          const form = m.$('#sched-form');
          const errEl = m.$('#sched-error');
          const msgsBox = m.$('[data-msgs]');
          const showErr = (text) => { errEl.textContent = text; errEl.classList.add('is-visible'); };
          const clearErr = () => { errEl.textContent = ''; errEl.classList.remove('is-visible'); };

          function syncTrigger() {
            m.$$('[data-trigger]').forEach((b) => b.classList.toggle('is-active', b.getAttribute('data-trigger') === trigger));
            const cp = m.$('[data-pane="cron"]');
            const op = m.$('[data-pane="webhook"]');
            if (cp) cp.hidden = trigger !== 'cron';
            if (op) op.hidden = trigger !== 'webhook';
          }
          function syncModel() {
            const sel = form.model;
            currentProvider = form.model_provider.value;
            if (!currentProvider) currentModel = '';
            else {
              const cat = catalog.find((p) => p.id === currentProvider);
              const models = cat ? cat.models : [];
              if (!currentModel || (models.length && !models.includes(currentModel))) currentModel = models[0] || '';
            }
            sel.innerHTML = modelOptionsHtml(currentProvider, currentModel);
            sel.disabled = !currentProvider;
            sel.value = currentModel;
          }
          function syncMsgs() {
            msgsBox.innerHTML = messagesHtml();
          }
          function readMsgs() {
            const rows = m.$$('[data-msg-row]', msgsBox);
            msgs = rows.map((row) => ({
              content: (row.querySelector('[data-msg-content]') || {}).value || '',
            }));
          }

          m.$$('[data-trigger]').forEach((b) => b.addEventListener('click', () => {
            trigger = b.getAttribute('data-trigger') === 'webhook' ? 'webhook' : 'cron';
            syncTrigger();
          }));
          m.$$('[data-copy-secret]').forEach((b) => b.addEventListener('click', () => {
            copyText(s.webhook_secret || '', '已复制密钥');
          }));
          m.$$('[data-rotate-secret]').forEach((b) => b.addEventListener('click', () => {
            rotateSecret = true;
            const note = m.$('[data-rotate-note]');
            if (note) note.hidden = false;
            b.disabled = true;
            b.textContent = '保存后重置';
          }));
          form.model_provider.addEventListener('change', () => {
            currentModel = '';
            syncModel();
          });
          form.model.addEventListener('change', () => { currentModel = form.model.value; });
          m.$('[data-msg-add]').addEventListener('click', () => {
            readMsgs();
            msgs.push({ content: '' });
            syncMsgs();
          });
          m.$('[data-msg-sample]').addEventListener('click', () => {
            readMsgs();
            const last = msgs[msgs.length - 1];
            if (msgs.length === 1 && !last.content.trim()) {
              msgs = [
                { content: '请查看最近的 git 提交和未提交改动，总结今天的工作进展。' },
                { content: '好的，请按模块列出改动点，并标出需要我确认的风险项。' },
              ];
            } else {
              msgs.push({ content: '请继续，按同样的格式输出下一步建议。' });
            }
            syncMsgs();
          });
          msgsBox.addEventListener('click', (e) => {
            const up = e.target.closest('[data-msg-up]');
            const down = e.target.closest('[data-msg-down]');
            const del = e.target.closest('[data-msg-del]');
            if (!up && !down && !del) return;
            e.preventDefault();
            readMsgs();
            if (up) {
              const i = Number(up.getAttribute('data-msg-up'));
              if (i > 0) { const t = msgs[i - 1]; msgs[i - 1] = msgs[i]; msgs[i] = t; }
            } else if (down) {
              const i = Number(down.getAttribute('data-msg-down'));
              if (i < msgs.length - 1) { const t = msgs[i + 1]; msgs[i + 1] = msgs[i]; msgs[i] = t; }
            } else if (del) {
              const i = Number(del.getAttribute('data-msg-del'));
              if (msgs.length > 1) msgs.splice(i, 1);
            }
            syncMsgs();
          });
          m.$('[data-act="cancel"]').addEventListener('click', () => m.close());
          m.$$('[data-cron-preset]').forEach((b) => b.addEventListener('click', () => {
            form.cron_expr.value = b.getAttribute('data-cron-preset') || '';
            try { form.cron_expr.focus(); } catch (e) {}
          }));

          form.addEventListener('submit', async (e) => {
            e.preventDefault();
            clearErr();
            readMsgs();
            const name = form.name.value.trim();
            if (!name) { showErr('请填写任务名称。'); form.name.focus(); return; }
            const projectId = form.project_id.value;
            if (!projectId) { showErr('请选择工作区。'); form.project_id.focus(); return; }
            const body = {
              name, enabled: isEdit ? !!s.enabled : true, project_id: projectId, trigger_kind: trigger,
              cron_expr: form.cron_expr.value.trim(),
              event_type: trigger === 'webhook' ? form.event_type.value.trim() : '',
              model_provider: form.model_provider.value,
              model: form.model_provider.value ? form.model.value : '',
              reasoning_effort: form.reasoning_effort.value,
              messages: msgs.map((x) => ({ content: x.content.trim() })),
            };
            if (trigger === 'cron') {
              if (!body.cron_expr) { showErr('请填写 cron 表达式。'); form.cron_expr.focus(); return; }
              if (body.cron_expr.split(/\s+/).length !== 5) { showErr('cron 表达式需要 5 段（分 时 日 月 星期），例如 0 9 * * *。'); form.cron_expr.focus(); return; }
            } else {
              if (!body.event_type) { showErr('请填写外部事件 type。'); form.event_type.focus(); return; }
              if (!/^[A-Za-z0-9._-]{1,64}$/.test(body.event_type)) { showErr('外部事件 type 只能包含字母、数字、-、_、.，最长 64 个字符。'); form.event_type.focus(); return; }
              if (isEdit && rotateSecret) body.rotate_secret = true;
            }
            if (!body.messages.length) { showErr('至少需要一条消息。'); return; }
            if (body.messages.some((x) => !x.content)) { showErr('每条消息的内容都不能为空。'); return; }
            m.setBusy(true);
            try {
              if (isEdit) await api('/schedules/' + encodeURIComponent(existing.id), { method: 'PATCH', body });
              else await api('/schedules', { method: 'POST', body });
              m.close();
              toast(isEdit ? '定时任务已保存' : '定时任务已创建', 'success');
              await load();
            } catch (err) {
              showErr(err.message || '保存失败');
              m.setBusy(false);
            }
          });
          syncTrigger();
          syncModel();
        },
        onClose() { if (editorModal === modal) editorModal = null; },
      });
      editorModal = modal;
    }

    async function patchSchedule(s, body, okMsg) {
      if (pending.has(s.id)) return;
      pending.add(s.id);
      renderAll();
      try {
        await api('/schedules/' + encodeURIComponent(s.id), { method: 'PATCH', body });
        toast(okMsg || '已保存', 'success');
      } catch (err) {
        toast(err.message || '操作失败', 'error');
      }
      pending.delete(s.id);
      await load();
    }

    el.addEventListener('click', async (e) => {
      if (e.target.closest('[data-add-schedule]')) { e.preventDefault(); openEditor(null); return; }
      if (e.target.closest('[data-refresh-schedules]')) { e.preventDefault(); await load(); return; }
      const toggle = e.target.closest('[data-toggle]');
      if (toggle) {
        const s = schedules.find((x) => x.id === toggle.getAttribute('data-toggle'));
        if (s) await patchSchedule(s, { enabled: !s.enabled }, s.enabled ? '已停用定时任务' : '已启用定时任务');
        return;
      }
      const run = e.target.closest('[data-run]');
      if (run) {
        const s = schedules.find((x) => x.id === run.getAttribute('data-run'));
        if (!s || pending.has(s.id)) return;
        pending.add(s.id);
        renderAll();
        try {
          await api('/schedules/' + encodeURIComponent(s.id) + '/run', { method: 'POST', body: {} });
          toast('已触发运行', 'success');
        } catch (err) {
          toast(err.message || '触发运行失败', 'error');
        }
        pending.delete(s.id);
        await load();
        if (runsModal && runsModalId === s.id) loadRuns();
        return;
      }
      const edit = e.target.closest('[data-edit]');
      if (edit) {
        const s = schedules.find((x) => x.id === edit.getAttribute('data-edit'));
        if (s) openEditor(s);
        return;
      }
      const runs = e.target.closest('[data-runs]');
      if (runs) {
        const s = schedules.find((x) => x.id === runs.getAttribute('data-runs'));
        if (s) openRuns(s);
        return;
      }
      const del = e.target.closest('[data-del]');
      if (del) {
        const s = schedules.find((x) => x.id === del.getAttribute('data-del'));
        if (!s) return;
        const ok = await confirmDialog({
          title: '删除这个定时任务？',
          message: `“${s.name || '未命名任务'}”会被移除，之后不会再自动触发；已有的会话与运行记录仍会保留。`,
          confirmLabel: '删除定时任务', danger: true,
        });
        if (!ok) return;
        try {
          await api('/schedules/' + encodeURIComponent(s.id), { method: 'DELETE' });
          toast('定时任务已删除', 'success');
          await load();
        } catch (err) {
          toast(err.message || '删除失败', 'error');
        }
      }
    });

    await load();
    return () => {
      disposed = true;
      stopTicker();
      if (editorModal) { try { editorModal.close(); } catch (e) {} editorModal = null; }
      if (runsModal) { try { runsModal.close(); } catch (e) {} runsModal = null; runsModalId = null; }
    };
  }

  window.EMA = window.EMA || {};
  E.pages = {
    openNewSession,
    createSessionInWorkspace,
    home: mountHome,
    workspace: mountWorkspace,
    prompts: mountPrompts,
    models: mountModels,
    skills: mountSkills,
    mcp: mountMcp,
    proxies: mountProxies,
    settings: mountSettings,
    schedules: mountSchedules,
  };
})();
