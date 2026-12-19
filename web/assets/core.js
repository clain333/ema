/* EMA web client · shared core: api, websocket, icons, formatting, markdown */
(function () {
  'use strict';

  const $ = (sel, root) => (root || document).querySelector(sel);
  const $$ = (sel, root) => Array.from((root || document).querySelectorAll(sel));

  const esc = (value) => String(value == null ? '' : value)
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;').replace(/'/g, '&#39;');

  const uid = (prefix) => (prefix || 'c') + Math.random().toString(36).slice(2, 9) + Date.now().toString(36).slice(-4);

  const debounce = (fn, ms) => {
    let t = null;
    const wrapped = (...args) => {
      clearTimeout(t);
      t = setTimeout(() => { t = null; fn(...args); }, ms);
    };
    wrapped.cancel = () => { clearTimeout(t); t = null; };
    wrapped.flush = (...args) => { if (t) { clearTimeout(t); t = null; fn(...args); } };
    return wrapped;
  };

  // ---------- formatting ----------
  function fmtBytes(n) {
    if (n == null || isNaN(n)) return '—';
    if (n < 1024) return n + ' B';
    if (n < 1024 * 1024) return (n / 1024).toFixed(n < 10240 ? 1 : 0) + ' KB';
    if (n < 1024 * 1024 * 1024) return (n / 1048576).toFixed(1) + ' MB';
    return (n / 1073741824).toFixed(1) + ' GB';
  }
  function fmtNum(n) {
    if (n == null || isNaN(n)) return '0';
    if (n >= 1000000) return (n / 1000000).toFixed(1).replace(/\.0$/, '') + 'M';
    if (n >= 10000) return (n / 1000).toFixed(0) + 'k';
    if (n >= 1000) return (n / 1000).toFixed(1).replace(/\.0$/, '') + 'k';
    return String(n);
  }
  function fmtTokens(n) { return fmtNum(n || 0); }
  function fmtDuration(ms) {
    if (ms == null) return '';
    if (ms < 1000) return Math.max(0, Math.round(ms)) + ' ms';
    if (ms < 60000) return (ms / 1000).toFixed(ms < 10000 ? 1 : 0) + ' s';
    const m = Math.floor(ms / 60000);
    const s = Math.round((ms % 60000) / 1000);
    return m + ' 分 ' + s + ' 秒';
  }
  function fmtClock(sec) {
    const s = Math.max(0, Math.floor(sec));
    const m = Math.floor(s / 60);
    return String(m).padStart(2, '0') + ':' + String(s % 60).padStart(2, '0');
  }
  function parseTime(v) {
    if (v == null) return null;
    if (typeof v === 'number') return v < 1e12 ? v * 1000 : v;
    const d = new Date(v);
    return isNaN(d.getTime()) ? null : d.getTime();
  }
  function fmtRelative(v) {
    const t = parseTime(v);
    if (!t) return '';
    const diff = Date.now() - t;
    if (diff < 45000) return '刚刚';
    if (diff < 3600000) return Math.floor(diff / 60000) + ' 分钟前';
    if (diff < 86400000) return Math.floor(diff / 3600000) + ' 小时前';
    if (diff < 7 * 86400000) return Math.floor(diff / 86400000) + ' 天前';
    const d = new Date(t);
    return (d.getMonth() + 1) + '月' + d.getDate() + '日';
  }
  function fmtDate(v) {
    const t = parseTime(v);
    if (!t) return '—';
    const d = new Date(t);
    const pad = (x) => String(x).padStart(2, '0');
    return d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + ' ' + pad(d.getHours()) + ':' + pad(d.getMinutes());
  }
  function fmtTimeShort(v) {
    const t = parseTime(v);
    if (!t) return '';
    const d = new Date(t);
    return String(d.getHours()).padStart(2, '0') + ':' + String(d.getMinutes()).padStart(2, '0');
  }
  function basename(path) {
    if (!path) return '';
    const p = String(path).replace(/[\\/]+$/, '');
    const parts = p.split(/[\\/]/);
    return parts[parts.length - 1] || p;
  }
  function dirname(path) {
    if (!path) return '';
    const p = String(path).replace(/[\\/]+$/, '');
    const i = Math.max(p.lastIndexOf('/'), p.lastIndexOf('\\'));
    return i > 0 ? p.slice(0, i) : '/';
  }
  function shortenPath(path, max) {
    if (!path) return '';
    const limit = max || 42;
    if (path.length <= limit) return path;
    const parts = path.split('/');
    if (parts.length <= 2) return '…' + path.slice(-limit + 1);
    return '…/' + parts.slice(-2).join('/');
  }
  function fmtArgsSummary(name, args) {
    if (!args || typeof args !== 'object') return '';
    const a = args;
    const first = (keys) => { for (const k of keys) { if (a[k] != null && String(a[k]).trim() !== '') return String(a[k]); } return ''; };
    const n = String(name || '');
    if (n === 'bash') return first(['command']);
    if (n === 'agent') {
      const action = first(['action']) || 'run';
      const role = first(['role', 'name', 'agent']);
      const task = first(['task', 'prompt', 'message']);
      return [action, role, task].filter(Boolean).join(' · ');
    }
    if (n === 'toolbox') {
      const action = first(['action']);
      const server = first(['server', 'server_id']);
      const tool = first(['tool', 'name']);
      if (action === 'describe' || action === 'call') return [action, server, tool].filter(Boolean).join(' · ');
      return first(['action', 'query', 'server']) || JSON.stringify(a).slice(0, 80);
    }
    if (n === 'skill') {
      return [first(['action']), first(['name', 'skill'])].filter(Boolean).join(' · ') || JSON.stringify(a).slice(0, 80);
    }
    if (n === 'read_file' || n === 'write_file' || n === 'edit_file' || n === 'delete_file') {
      return first(['path', 'file', 'file_path']);
    }
    if (n === 'list_files') return first(['path', 'dir']) || '.';
    const v = first(['path', 'command', 'query', 'url', 'name', 'pattern', 'description']);
    if (v) return v;
    const s = JSON.stringify(a);
    return s.length > 90 ? s.slice(0, 87) + '…' : s;
  }
  function toolLabel(name) {
    if (!name) return '工具';
    if (name.startsWith('mcp__')) {
      const rest = name.slice(5);
      const i = rest.indexOf('__');
      return i > 0 ? rest.slice(i + 2) : rest;
    }
    const map = {
      bash: '终端', agent: '子代理', toolbox: '工具箱', skill: '技能',
      read_file: '读取文件', write_file: '写入文件', edit_file: '编辑文件', delete_file: '删除文件',
      list_files: '列出文件', search: '搜索', grep: '搜索', glob: '查找文件', web_fetch: '抓取网页', web_search: '网页搜索',
      update_plan: '更新计划', todo: '任务清单', memory: '记忆', ask_user: '询问用户',
    };
    return map[name] || name;
  }

  // ---------- icons ----------
  const ICONS = {
    plus: '<path d="M12 5v14M5 12h14"/>',
    chat: '<path d="M21 12a8 8 0 0 1-8 8H5l-2 2V12a8 8 0 0 1 8-8h2a8 8 0 0 1 8 8Z"/>',
    folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>',
    home: '<path d="M4 11l8-7 8 7"/><path d="M6 10v9h12v-9"/><path d="M10 19v-5h4v5"/>',
    prompt: '<path d="M4 5h16v14H4z"/><path d="M8 10l2.5 2L8 14M13 14h3"/>',
    skill: '<path d="M12 3l1.9 5.4L19 10l-5.1 1.6L12 17l-1.9-5.4L5 10l5.1-1.6Z"/><path d="M18.5 15.5l.7 2 2 .7-2 .7-.7 2-.7-2-2-.7 2-.7Z"/>',
    mcp: '<path d="M9 7V3M15 7V3M7 7h10v4a5 5 0 0 1-10 0Z"/><path d="M12 16v5"/>',
    model: '<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/>',
    settings: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>',
    send: '<path d="M12 19V5M6 11l6-6 6 6"/>',
    stop: '<rect x="6" y="6" width="12" height="12" rx="2"/>',
    clip: '<path d="M20 11.5l-7.8 7.8a5 5 0 0 1-7-7L13 4.5a3.4 3.4 0 0 1 4.8 4.8l-7.6 7.6a1.8 1.8 0 0 1-2.6-2.6l7-7"/>',
    image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="M21 15l-5-5-9 9"/>',
    chevron: '<path d="M6 9l6 6 6-6"/>',
    chevronRight: '<path d="M9 6l6 6-6 6"/>',
    more: '<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>',
    panel: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/>',
    x: '<path d="M6 6l12 12M18 6L6 18"/>',
    check: '<path d="M5 12.5l4.5 4.5L19 7.5"/>',
    copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>',
    refresh: '<path d="M20 11a8 8 0 0 0-14.3-3.6L4 9M4 4v5h5M4 13a8 8 0 0 0 14.3 3.6L20 15M20 20v-5h-5"/>',
    search: '<circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/>',
    edit: '<path d="M4 20h4l10.5-10.5a2.1 2.1 0 0 0-3-3L5 17Z"/><path d="M14 7l3 3"/>',
    trash: '<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5"/>',
    pin: '<path d="M9 4h6l-1 6 3 3H7l3-3Z"/><path d="M12 13v7"/>',
    download: '<path d="M12 4v11M7 10l5 5 5-5M4 20h16"/>',
    terminal: '<path d="M4 6l5 5-5 5M12 17h8"/>',
    file: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>',
    diff: '<path d="M8 4v16M16 4v16M5 8h6M13 16h6"/>',
    menu: '<path d="M4 7h16M4 12h16M4 17h16"/>',
    clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
    alert: '<path d="M12 3L2.5 20h19Z"/><path d="M12 9v5M12 17h.01"/>',
    info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5h.01"/>',
    external: '<path d="M14 4h6v6M20 4l-9 9M10 6H5v13h13v-5"/>',
    play: '<path d="M8 5l11 7-11 7Z"/>',
    arrowUp: '<path d="M12 19V5M6 11l6-6 6 6"/>',
    arrowDown: '<path d="M12 5v14M6 13l6 6 6-6"/>',
    arrowLeft: '<path d="M19 12H5M11 6l-6 6 6 6"/>',
    lock: '<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
    eye: '<path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/>',
    key: '<circle cx="8" cy="15" r="4"/><path d="M11 12l9-9M17 6l3 3M14 9l2 2"/>',
    globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3.5 3 14.5 0 18-3-3.5-3-14.5 0-18Z"/>',
    shield: '<path d="M12 3l8 3v6c0 4.5-3.2 7.8-8 9-4.8-1.2-8-4.5-8-9V6Z"/><path d="M9 12l2 2 4-4"/>',
    server: '<rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5h.01M7 16.5h.01"/>',
    save: '<path d="M5 4h11l3 3v13H5Z"/><path d="M8 4v5h7V4M8 20v-6h8v6"/>',
    sidebar: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>',
    git: '<circle cx="6" cy="6" r="2.5"/><circle cx="6" cy="18" r="2.5"/><circle cx="18" cy="12" r="2.5"/><path d="M6 8.5v7M8.5 6H12a4 4 0 0 1 4 4v0"/>',
    spark: '<path d="M12 3v4M12 17v4M3 12h4M17 12h4M5.6 5.6l2.8 2.8M15.6 15.6l2.8 2.8M18.4 5.6l-2.8 2.8M8.4 15.6l-2.8 2.8"/>',
    branch: '<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="9" r="2"/><path d="M6 7v10M18 11c0 4-6 3-12 6"/>',
    upload: '<path d="M12 20V9M7 13l5-5 5 5M4 4h16"/>',
    filePlus: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4M12 11v6M9 14h6"/>',
    list: '<path d="M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01"/>',
    eyeOff: '<path d="M3 3l18 18M10.6 6.2A10.6 10.6 0 0 1 12 6c6 0 10 6 10 6a17 17 0 0 1-3 3.6M6.2 6.9A17 17 0 0 0 2 12s4 6 10 6c1.6 0 3-.4 4.3-1"/>',
  };
  ICONS.message = ICONS.chat;
  ICONS.fileText = ICONS.file;
  ICONS.cpu = ICONS.model;
  ICONS.inbox = ICONS.list;
  ICONS.bot = ICONS.spark;
  ICONS.archive = ICONS.folder;
  ICONS.chevUp = ICONS.arrowUp;
  ICONS.chevDown = ICONS.arrowDown;
  ICONS.sliders = ICONS.settings;
  ICONS.uploadCloud = ICONS.upload;
  ICONS.agent = ICONS.spark;
  ICONS.chevronDown = ICONS.arrowDown;
  ICONS.chevronUp = ICONS.arrowUp;
  ICONS.folderPlus = ICONS.folder;
  ICONS.fork = ICONS.branch;
  ICONS.layers = ICONS.list;
  ICONS.paperclip = ICONS.clip;
  ICONS.shieldAlert = ICONS.shield;
  ICONS.scissors = '<circle cx="6" cy="6" r="2.5"/><circle cx="6" cy="18" r="2.5"/><path d="M8 8l12 10M8 16L20 6"/>';
  function icon(name, size) {
    const body = ICONS[name] || ICONS.info;
    const s = size || 18;
    return '<svg class="ico" width="' + s + '" height="' + s + '" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + body + '</svg>';
  }

  // ---------- markdown ----------
  let hljsReady = typeof window.hljs !== 'undefined';
  function highlightCode(code, lang) {
    if (!hljsReady) return esc(code);
    try {
      const language = (lang || '').toLowerCase();
      if (language && window.hljs.getLanguage && window.hljs.getLanguage(language)) {
        return window.hljs.highlight(code, { language, ignoreIllegals: true }).value;
      }
      if (code.length < 12000) {
        return window.hljs.highlightAuto(code).value;
      }
    } catch (e) { /* fall through */ }
    return esc(code);
  }

  function inlineMarkdown(text) {
    let s = esc(text);
    s = s.replace(/`([^`\n]+)`/g, (m, code) => '<code class="md-inline-code">' + code + '</code>');
    s = s.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (m, label, url) => '<a href="' + url + '" target="_blank" rel="noopener noreferrer">' + label + '</a>');
    s = s.replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>');
    s = s.replace(/(^|[\s(])\*([^*\n]+)\*/g, '$1<em>$2</em>');
    s = s.replace(/~~([^~\n]+)~~/g, '<del>$1</del>');
    return s;
  }

  function renderMarkdown(src) {
    if (!src) return '';
    let text = String(src).replace(/\r\n?/g, '\n');
    const blocks = [];
    const stash = (html) => { const k = '\u0000B' + blocks.length + '\u0000'; blocks.push(html); return k; };

    // fenced code
    text = text.replace(/```([^\n`]*)\n([\s\S]*?)```/g, (m, info, code) => {
      const lang = (info || '').trim().split(/\s+/)[0];
      const highlighted = highlightCode(code.replace(/\n$/, ''), lang);
      const label = lang ? '<span class="code-lang">' + esc(lang) + '</span>' : '<span class="code-lang">代码</span>';
      return stash('<div class="md-code"><div class="md-code-bar">' + label + '<button class="code-copy" type="button" data-copy-code="1" title="复制代码" aria-label="复制代码">' + icon('copy', 14) + '</button></div><pre><code class="hljs">' + highlighted + '</code></pre></div>');
    });

    const lines = text.split('\n');
    const out = [];
    let i = 0;
    const isBlank = (l) => /^\s*$/.test(l);
    while (i < lines.length) {
      const line = lines[i];
      if (isBlank(line)) { i++; continue; }
      if (/^\u0000B\d+\u0000$/.test(line.trim())) { out.push(line.trim()); i++; continue; }
      let m;
      if ((m = line.match(/^(#{1,6})\s+(.*)$/))) {
        const level = Math.min(6, m[1].length);
        out.push('<h' + level + '>' + inlineMarkdown(m[2].replace(/\s+#+\s*$/, '')) + '</h' + level + '>');
        i++; continue;
      }
      if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) { out.push('<hr>'); i++; continue; }
      if (/^\s*>/.test(line)) {
        const buf = [];
        while (i < lines.length && /^\s*>/.test(lines[i])) { buf.push(lines[i].replace(/^\s*>\s?/, '')); i++; }
        out.push('<blockquote>' + renderMarkdown(buf.join('\n')) + '</blockquote>');
        continue;
      }
      // table
      if (line.includes('|') && i + 1 < lines.length && /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/.test(lines[i + 1])) {
        const splitRow = (r) => r.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map((c) => c.trim());
        const head = splitRow(line);
        i += 2;
        const rows = [];
        while (i < lines.length && lines[i].includes('|') && !isBlank(lines[i])) { rows.push(splitRow(lines[i])); i++; }
        let html = '<div class="md-table-wrap"><table><thead><tr>' + head.map((c) => '<th>' + inlineMarkdown(c) + '</th>').join('') + '</tr></thead><tbody>';
        html += rows.map((r) => '<tr>' + head.map((_, idx) => '<td>' + inlineMarkdown(r[idx] || '') + '</td>').join('') + '</tr>').join('');
        html += '</tbody></table></div>';
        out.push(html); continue;
      }
      // lists
      if (/^\s*([-*+]|\d+[.)])\s+/.test(line)) {
        const ordered = /^\s*\d+[.)]\s+/.test(line);
        const items = [];
        while (i < lines.length && /^\s*([-*+]|\d+[.)])\s+/.test(lines[i])) {
          const item = lines[i].replace(/^\s*([-*+]|\d+[.)])\s+/, '');
          items.push(item);
          i++;
          while (i < lines.length && /^\s{2,}\S/.test(lines[i]) && !/^\s*([-*+]|\d+[.)])\s+/.test(lines[i])) {
            items[items.length - 1] += '\n' + lines[i].trim();
            i++;
          }
        }
        const tag = ordered ? 'ol' : 'ul';
        out.push('<' + tag + '>' + items.map((it) => '<li>' + inlineMarkdown(it).replace(/\n/g, '<br>') + '</li>').join('') + '</' + tag + '>');
        continue;
      }
      // paragraph
      const buf = [];
      while (i < lines.length && !isBlank(lines[i]) && !/^(#{1,6}\s|```|\s*>|\s*([-*+]|\d+[.)])\s+)/.test(lines[i]) && !/^\u0000B\d+\u0000$/.test(lines[i].trim())) {
        buf.push(lines[i]); i++;
      }
      if (buf.length) out.push('<p>' + inlineMarkdown(buf.join('\n')).replace(/\n/g, '<br>') + '</p>');
      else { out.push('<p>' + inlineMarkdown(line) + '</p>'); i++; }
    }
    let html = out.join('\n');
    html = html.replace(/\u0000B(\d+)\u0000/g, (m, idx) => blocks[Number(idx)] || '');
    return html;
  }

  // ---------- api ----------
  class ApiError extends Error {
    constructor(message, code, status, data) {
      super(message);
      this.name = 'ApiError';
      this.code = code || 'EMA_ERROR';
      this.status = status || 0;
      this.data = data || {};
    }
  }

  async function api(path, opts) {
    const options = Object.assign({ method: 'GET', headers: {} }, opts || {});
    const method = String(options.method || 'GET').toUpperCase();
    let body = options.body;
    // Endpoints that take a JSON body (even an empty one) require the
    // Content-Type header, so give bodyless POST/PATCH/PUT requests an empty
    // JSON object instead of letting the server reject them.
    if (body === undefined && (method === 'POST' || method === 'PATCH' || method === 'PUT')) {
      body = {};
    }
    if (body !== undefined && !(body instanceof FormData) && typeof body !== 'string') {
      body = JSON.stringify(body);
      options.headers['Content-Type'] = 'application/json';
    }
    options.body = body;
    options.credentials = 'same-origin';
    options.headers['Accept'] = options.headers['Accept'] || 'application/json';
    let res;
    try {
      res = await fetch('/api' + path, options);
    } catch (e) {
      throw new ApiError('无法连接 EMA 服务，请确认服务仍在运行。', 'EMA_NETWORK', 0);
    }
    if (res.status === 204) return null;
    const ctype = res.headers.get('content-type') || '';
    let data = null;
    if (ctype.includes('application/json')) {
      try { data = await res.json(); } catch (e) { data = null; }
    } else {
      data = await res.text();
    }
    if (!res.ok) {
      const msg = data && data.message ? data.message : (typeof data === 'string' && data ? data : ('请求失败（' + res.status + '）'));
      const err = new ApiError(msg, data && data.code, res.status, data);
      if (res.status === 401) {
        if (window.EMA && window.EMA.onUnauthorized) window.EMA.onUnauthorized();
      }
      throw err;
    }
    return data;
  }

  // ---------- websocket ----------
  const WS = {
    socket: null,
    connected: false,
    connecting: false,
    ready: false,
    handlers: new Set(),
    statusHandlers: new Set(),
    pending: new Map(),
    retry: 0,
    retryTimer: null,
    pingTimer: null,
    lastPong: 0,
    closedByUs: false,

    onMessage(fn) { this.handlers.add(fn); return () => this.handlers.delete(fn); },
    onStatus(fn) { this.statusHandlers.add(fn); return () => this.statusHandlers.delete(fn); },

    connect() {
      if (this.connecting || (this.socket && this.socket.readyState === WebSocket.OPEN)) return;
      this.connecting = true;
      this.closedByUs = false;
      const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
      let ws;
      try { ws = new WebSocket(proto + '//' + location.host + '/ws'); }
      catch (e) { this.connecting = false; this.scheduleReconnect(); return; }
      this.socket = ws;
      ws.onopen = () => {
        this.connecting = false;
        this.connected = true;
        this.ready = false;
        this.retry = 0;
        this.lastPong = Date.now();
        this.emitStatus('connected');
        ws.send(JSON.stringify({ op: 'hello', protocol: 1, client: 'ema-web' }));
        this.ready = true;
        this.handlers.forEach((fn) => { try { fn({ type: '__connected' }); } catch (e) {} });
        this.startPing();
      };
      ws.onmessage = (ev) => {
        let msg;
        try { msg = JSON.parse(ev.data); } catch (e) { return; }
        if (msg.type === 'pong') { this.lastPong = Date.now(); return; }
        if (msg.type === 'ack' && msg.req_id && this.pending.has(msg.req_id)) {
          const p = this.pending.get(msg.req_id);
          this.pending.delete(msg.req_id);
          p.resolve(msg);
          return;
        }
        if (msg.type === 'error' && msg.req_id && this.pending.has(msg.req_id)) {
          const p = this.pending.get(msg.req_id);
          this.pending.delete(msg.req_id);
          p.reject(new ApiError(msg.message || '操作失败', msg.code, 0, msg));
          return;
        }
        if (msg.type === 'error') {
          if (window.EMA && window.EMA.toast) window.EMA.toast(msg.message || '操作失败', 'error');
        }
        this.handlers.forEach((fn) => { try { fn(msg); } catch (e) { console.error(e); } });
      };
      ws.onclose = (ev) => {
        this.connecting = false;
        const wasConnected = this.connected;
        this.connected = false;
        this.ready = false;
        this.stopPing();
        this.pending.forEach((p) => p.reject(new ApiError('连接已断开', 'EMA_WS_CLOSED', 0)));
        this.pending.clear();
        if (ev.code === 4401) {
          this.closedByUs = true;
          if (window.EMA && window.EMA.onUnauthorized) window.EMA.onUnauthorized();
          return;
        }
        if (!this.closedByUs) {
          if (wasConnected) this.emitStatus('reconnecting');
          this.scheduleReconnect();
        }
      };
      ws.onerror = () => {};
    },

    startPing() {
      this.stopPing();
      this.pingTimer = setInterval(() => {
        if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return;
        if (Date.now() - this.lastPong > 40000) {
          try { this.socket.close(); } catch (e) {}
          return;
        }
        try { this.socket.send(JSON.stringify({ op: 'ping' })); } catch (e) {}
      }, 15000);
    },
    stopPing() { if (this.pingTimer) { clearInterval(this.pingTimer); this.pingTimer = null; } },

    scheduleReconnect() {
      if (this.retryTimer) return;
      const delay = Math.min(8000, 600 * Math.pow(1.7, Math.min(this.retry, 6)));
      this.retry++;
      this.emitStatus('reconnecting');
      this.retryTimer = setTimeout(() => {
        this.retryTimer = null;
        this.connect();
      }, delay);
    },

    emitStatus(status) {
      this.statusHandlers.forEach((fn) => { try { fn(status); } catch (e) {} });
    },

    send(op, timeoutMs) {
      return new Promise((resolve, reject) => {
        if (!this.socket || this.socket.readyState !== WebSocket.OPEN) {
          reject(new ApiError('尚未连接到 EMA 服务', 'EMA_WS_OFFLINE', 0));
          return;
        }
        const payload = Object.assign({}, op);
        if (!payload.op) payload.op = 'prompt';
        if (!payload.req_id) payload.req_id = uid('req');
        const timer = setTimeout(() => {
          if (this.pending.has(payload.req_id)) {
            this.pending.delete(payload.req_id);
            reject(new ApiError('操作超时，请重试', 'EMA_TIMEOUT', 0));
          }
        }, timeoutMs || 20000);
        this.pending.set(payload.req_id, {
          resolve: (v) => { clearTimeout(timer); resolve(v); },
          reject: (e) => { clearTimeout(timer); reject(e); },
        });
        try { this.socket.send(JSON.stringify(payload)); }
        catch (e) {
          this.pending.delete(payload.req_id);
          clearTimeout(timer);
          reject(new ApiError('发送失败，连接可能已断开', 'EMA_WS_SEND', 0));
        }
      });
    },

    subscribe(sessionId, afterSeq) {
      return this.send({ op: 'subscribe', session_id: sessionId, after_seq: afterSeq || 0 });
    },
    unsubscribe(sessionId) {
      if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return Promise.resolve();
      return this.send({ op: 'unsubscribe', session_id: sessionId }).catch(() => {});
    },
    close() {
      this.closedByUs = true;
      if (this.retryTimer) { clearTimeout(this.retryTimer); this.retryTimer = null; }
      this.stopPing();
      if (this.socket) { try { this.socket.close(); } catch (e) {} }
      this.socket = null;
      this.connected = false;
      this.connecting = false;
    },
  };

  // ---------- toast ----------
  function ensureToastHost() {
    let host = $('#toast-host');
    if (!host) {
      host = document.createElement('div');
      host.id = 'toast-host';
      host.className = 'toast-host';
      host.setAttribute('role', 'status');
      host.setAttribute('aria-live', 'polite');
      document.body.appendChild(host);
    }
    return host;
  }
  function toast(message, kind, opts) {
    const host = ensureToastHost();
    const el = document.createElement('div');
    el.className = 'toast toast-' + (kind || 'info');
    const iconName = kind === 'error' ? 'alert' : kind === 'success' ? 'check' : 'info';
    el.innerHTML = '<span class="toast-ico">' + icon(iconName, 16) + '</span><span class="toast-msg">' + esc(message) + '</span>';
    if (opts && opts.action) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'toast-action';
      btn.textContent = opts.action.label;
      btn.addEventListener('click', () => { opts.action.run(); dismiss(); });
      el.appendChild(btn);
    }
    host.appendChild(el);
    requestAnimationFrame(() => el.classList.add('is-in'));
    let timer = setTimeout(dismiss, (opts && opts.duration) || (kind === 'error' ? 6500 : 3800));
    function dismiss() {
      clearTimeout(timer);
      el.classList.remove('is-in');
      el.classList.add('is-out');
      setTimeout(() => el.remove(), 220);
    }
    el.addEventListener('click', (e) => { if (e.target === el || e.target.closest('.toast-msg')) dismiss(); });
    return dismiss;
  }

  // ---------- modal ----------
  const modalStack = [];
  function openModal(opts) {
    const root = $('#modal-root') || (() => {
      const r = document.createElement('div');
      r.id = 'modal-root';
      document.body.appendChild(r);
      return r;
    })();
    const overlay = document.createElement('div');
    overlay.className = 'modal-overlay';
    const dialog = document.createElement('div');
    dialog.className = 'modal ' + (opts.size ? 'modal-' + opts.size : '');
    dialog.setAttribute('role', 'dialog');
    dialog.setAttribute('aria-modal', 'true');
    if (opts.label) dialog.setAttribute('aria-label', opts.label);
    dialog.innerHTML = opts.html || '';
    overlay.appendChild(dialog);
    root.appendChild(overlay);
    requestAnimationFrame(() => overlay.classList.add('is-in'));

    const previousFocus = document.activeElement;
    const api = {
      overlay, dialog,
      close(result) {
        overlay.classList.remove('is-in');
        setTimeout(() => overlay.remove(), 180);
        const idx = modalStack.indexOf(api);
        if (idx >= 0) modalStack.splice(idx, 1);
        if (previousFocus && previousFocus.focus) { try { previousFocus.focus(); } catch (e) {} }
        if (opts.onClose) opts.onClose(result);
      },
      setBusy(busy) {
        dialog.classList.toggle('is-busy', !!busy);
        $$('button, input, textarea, select', dialog).forEach((el) => { el.disabled = !!busy; });
      },
      $: (sel) => $(sel, dialog),
      $$: (sel) => $$(sel, dialog),
    };
    overlay.addEventListener('mousedown', (e) => { if (e.target === overlay && opts.dismissable !== false) api.close(); });
    modalStack.push(api);
    setTimeout(() => {
      const target = opts.initialFocus ? $(opts.initialFocus, dialog) : $('input, textarea, select, button.primary, button', dialog);
      if (target) { try { target.focus(); } catch (e) {} }
    }, 30);
    if (opts.onMount) opts.onMount(api);
    return api;
  }
  function closeTopModal() {
    if (!modalStack.length) return false;
    modalStack[modalStack.length - 1].close();
    return true;
  }
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && modalStack.length) {
      e.preventDefault();
      closeTopModal();
    }
  });

  function confirmDialog(opts) {
    return new Promise((resolve) => {
      let done = false;
      const modal = openModal({
        label: opts.title || '确认',
        size: 'sm',
        html: '<div class="modal-head"><h2 class="modal-title">' + esc(opts.title || '确认操作') + '</h2></div>' +
          '<div class="modal-body"><p class="confirm-text">' + esc(opts.message || '') + '</p>' +
          (opts.detail ? '<p class="confirm-detail">' + esc(opts.detail) + '</p>' : '') + '</div>' +
          '<div class="modal-foot"><button type="button" class="btn ghost" data-act="cancel">' + esc(opts.cancelLabel || '取消') + '</button>' +
          '<button type="button" class="btn ' + (opts.danger ? 'danger' : 'primary') + '" data-act="ok">' + esc(opts.confirmLabel || '确认') + '</button></div>',
        onMount(m) {
          m.$('[data-act="cancel"]').addEventListener('click', () => m.close(false));
          m.$('[data-act="ok"]').addEventListener('click', () => m.close(true));
          setTimeout(() => { const b = m.$('[data-act="ok"]'); if (b) b.focus(); }, 20);
        },
        onClose(result) { if (!done) { done = true; resolve(result === true); } },
      });
    });
  }

  function promptDialog(opts) {
    return new Promise((resolve) => {
      let done = false;
      const modal = openModal({
        label: opts.title || '输入',
        size: 'sm',
        html: '<form class="modal-form"><div class="modal-head"><h2 class="modal-title">' + esc(opts.title || '') + '</h2></div>' +
          '<div class="modal-body">' + (opts.description ? '<p class="confirm-text">' + esc(opts.description) + '</p>' : '') +
          '<label class="field"><span class="field-label">' + esc(opts.label || '') + '</span>' +
          (opts.multiline ? '<textarea class="input" rows="4" name="value">' + esc(opts.value || '') + '</textarea>' : '<input class="input" type="text" name="value" value="' + esc(opts.value || '') + '" autocomplete="off" ' + (opts.placeholder ? 'placeholder="' + esc(opts.placeholder) + '"' : '') + '>') +
          '</label></div><div class="modal-foot"><button type="button" class="btn ghost" data-act="cancel">取消</button>' +
          '<button type="submit" class="btn primary">' + esc(opts.confirmLabel || '确定') + '</button></div></form>',
        onMount(m) {
          const input = m.$('input, textarea');
          if (input) { input.focus(); if (input.select && !opts.multiline) input.select(); }
          m.$('[data-act="cancel"]').addEventListener('click', () => m.close(null));
          m.$('form').addEventListener('submit', (e) => {
            e.preventDefault();
            const value = m.$('input, textarea').value;
            if (opts.required !== false && !value.trim()) { m.$('input, textarea').focus(); return; }
            m.close(value);
          });
        },
        onClose(result) { if (!done) { done = true; resolve(result); } },
      });
    });
  }

  // ---------- popover menu ----------
  let openMenuState = null;
  function closeMenu() {
    if (!openMenuState) return;
    const { el, cleanup } = openMenuState;
    cleanup();
    el.remove();
    openMenuState = null;
  }
  function openMenu(anchor, items, opts) {
    closeMenu();
    const el = document.createElement('div');
    el.className = 'menu-pop';
    el.setAttribute('role', 'menu');
    items.forEach((item) => {
      if (item.sep) { const sep = document.createElement('div'); sep.className = 'menu-sep'; el.appendChild(sep); return; }
      if (item.label && item.header) { const lab = document.createElement('div'); lab.className = 'menu-label'; lab.textContent = item.label; el.appendChild(lab); return; }
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'menu-item' + (item.danger ? ' danger' : '') + (item.selected ? ' is-selected' : '');
      btn.setAttribute('role', 'menuitem');
      btn.innerHTML = (item.icon ? icon(item.icon, 16) : '') + '<span>' + esc(item.label) + '</span>' + (item.hint ? '<span class="menu-hint">' + esc(item.hint) + '</span>' : '') + (item.selected ? icon('check', 14) : '');
      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        closeMenu();
        if (item.onClick) item.onClick();
      });
      el.appendChild(btn);
    });
    document.body.appendChild(el);
    const rect = anchor.getBoundingClientRect();
    const width = el.offsetWidth;
    const height = el.offsetHeight;
    let left = rect.left;
    let top = rect.bottom + 6;
    if (opts && opts.align === 'right') left = rect.right - width;
    if (left + width > window.innerWidth - 8) left = window.innerWidth - width - 8;
    if (left < 8) left = 8;
    if (top + height > window.innerHeight - 8) top = Math.max(8, rect.top - height - 6);
    el.style.left = left + 'px';
    el.style.top = top + 'px';
    const onDown = (e) => { if (!el.contains(e.target) && e.target !== anchor && !anchor.contains(e.target)) closeMenu(); };
    const onKey = (e) => { if (e.key === 'Escape') { e.stopPropagation(); closeMenu(); } };
    const onScroll = () => closeMenu();
    setTimeout(() => {
      document.addEventListener('mousedown', onDown);
      document.addEventListener('keydown', onKey, true);
      window.addEventListener('resize', onScroll);
    }, 0);
    const cleanup = () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey, true);
      window.removeEventListener('resize', onScroll);
    };
    openMenuState = { el, cleanup };
    return el;
  }

  // copy helper
  async function copyText(text, okMessage) {
    try {
      if (navigator.clipboard && window.isSecureContext) {
        await navigator.clipboard.writeText(text);
      } else {
        const ta = document.createElement('textarea');
        ta.value = text; ta.style.position = 'fixed'; ta.style.opacity = '0';
        document.body.appendChild(ta); ta.select();
        document.execCommand('copy'); ta.remove();
      }
      toast(okMessage || '已复制', 'success');
      return true;
    } catch (e) {
      toast('复制失败，请手动选择文本', 'error');
      return false;
    }
  }

  // ---------- notification chimes ----------
  // Short WebAudio tones generated on the fly: no audio files, and WebAudio
  // is not restricted by the page CSP. The AudioContext is created lazily and
  // resumed on user gestures so autoplay policies do not silence the chime.
  const chimes = (() => {
    let ctx = null;

    function getCtx() {
      if (ctx) return ctx;
      const AC = window.AudioContext || window.webkitAudioContext;
      if (!AC) return null;
      try { ctx = new AC(); } catch (_) { ctx = null; }
      return ctx;
    }

    function resume(c) {
      if (c && c.state === 'suspended' && c.resume) {
        try { const p = c.resume(); if (p && p.catch) p.catch(() => {}); } catch (_) {}
      }
    }

    function unlock() {
      const c = getCtx();
      if (c) resume(c);
    }

    // Autoplay policies keep a fresh AudioContext suspended until a gesture.
    if (typeof window !== 'undefined' && window.addEventListener) {
      ['pointerdown', 'keydown', 'touchstart'].forEach((ev) => {
        window.addEventListener(ev, unlock, { passive: true, capture: true });
      });
    }

    function tone(c, freq, startAt, dur, peak) {
      const osc = c.createOscillator();
      const gain = c.createGain();
      osc.type = 'sine';
      osc.frequency.setValueAtTime(freq, startAt);
      gain.gain.setValueAtTime(0.0001, startAt);
      gain.gain.exponentialRampToValueAtTime(peak, startAt + 0.015);
      gain.gain.exponentialRampToValueAtTime(0.0001, startAt + dur);
      osc.connect(gain);
      gain.connect(c.destination);
      osc.start(startAt);
      osc.stop(startAt + dur + 0.02);
    }

    const PATTERNS = {
      // run finished: gentle rising two-note chime
      done: [[660, 0, 0.16, 0.16], [880, 0.14, 0.22, 0.16]],
      // approval needed: three quick, higher pulses
      approval: [[988, 0, 0.1, 0.22], [988, 0.16, 0.1, 0.22], [1319, 0.32, 0.2, 0.22]],
    };

    function play(kind) {
      const pattern = PATTERNS[kind] || PATTERNS.done;
      const c = getCtx();
      if (!c) return false;
      try {
        resume(c);
        const t0 = (c.currentTime || 0) + 0.02;
        for (const [freq, off, dur, peak] of pattern) tone(c, freq, t0 + off, dur, peak);
        return true;
      } catch (_) {
        return false;
      }
    }

    return { play, unlock, patterns: PATTERNS };
  })();

  // highlight helper for code viewer
  function highlightToHtml(text, lang) {
    return highlightCode(text || '', lang || '');
  }

  // relative time ticker callback registry
  function refreshTimes(root) {
    $$('[data-relative-time]', root || document).forEach((el) => {
      const t = parseTime(el.getAttribute('data-relative-time'));
      if (t) el.textContent = fmtRelative(t);
    });
  }

  window.EMA = Object.assign(window.EMA || {}, {
    $, $$, esc, uid, debounce, icon,
    fmtBytes, fmtNum, fmtTokens, fmtDuration, fmtClock, parseTime, fmtRelative, fmtDate, fmtTimeShort,
    basename, dirname, shortenPath, fmtArgsSummary, toolLabel,
    renderMarkdown, highlightCode, highlightToHtml,
    api, ApiError, ws: WS,
    toast, openModal, closeTopModal, confirmDialog, promptDialog, copyText, refreshTimes, openMenu, closeMenu,
    modalStack,
    chimes,
  });
})();
