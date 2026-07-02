// Gurgeh — Frontend Shell (v2: Prompt-centric)
// Hash-based SPA router, keyboard nav, API client

(function () {
  'use strict';

  // ── API Client ──────────────────────────────────
  // The launch token arrives once via ?token= in the URL gurgeh prints;
  // persist it so hash-navigation and reloads keep working, and send it on
  // every state-changing request (the server rejects mutations without it).
  const authToken = (() => {
    const fromUrl = new URLSearchParams(location.search).get('token');
    if (fromUrl) {
      sessionStorage.setItem('gurgeh_token', fromUrl);
      return fromUrl;
    }
    return sessionStorage.getItem('gurgeh_token') || '';
  })();

  const api = {
    async get(path) {
      const res = await fetch(`/api${path}`);
      if (!res.ok) throw new Error(`${res.status} ${res.statusText}`);
      return res.json();
    },
    async patch(path, body) {
      const res = await fetch(`/api${path}`, {
        method: 'PATCH',
        headers: {
          'Content-Type': 'application/json',
          'X-Gurgeh-Token': authToken,
        },
        body: JSON.stringify(body),
      });
      if (!res.ok) throw new Error(`${res.status} ${res.statusText}`);
      return res.json();
    },
  };

  // ── Router ──────────────────────────────────────
  const routes = [];

  function route(pattern, handler) {
    const paramNames = [];
    const re = new RegExp(
      '^' +
        pattern.replace(/:(\w+)/g, (_, name) => {
          paramNames.push(name);
          return '([^/]+)';
        }) +
        '$'
    );
    routes.push({ re, paramNames, handler });
  }

  function navigate(hash) {
    if (hash !== location.hash) {
      location.hash = hash;
    } else {
      onHashChange();
    }
  }

  function onHashChange() {
    const hash = location.hash.slice(1) || '/';
    const path = hash.startsWith('/') ? hash : '/' + hash;

    for (const r of routes) {
      const m = path.match(r.re);
      if (m) {
        const params = {};
        r.paramNames.forEach((name, i) => {
          params[name] = decodeURIComponent(m[i + 1]);
        });
        r.handler(params);
        return;
      }
    }

    // Fallback
    navigate('#/');
  }

  // ── State ───────────────────────────────────────
  const state = {
    currentPage: null,
    selectedIndex: 0,
    listItems: [],
    promptId: null,
  };

  // ── Keyboard Navigation ─────────────────────────
  const keyHandlers = {};

  function registerKeys(handlers) {
    Object.assign(keyHandlers, handlers);
  }

  function clearKeys() {
    Object.keys(keyHandlers).forEach((k) => delete keyHandlers[k]);
  }

  document.addEventListener('keydown', (e) => {
    if (
      e.target.tagName === 'INPUT' ||
      e.target.tagName === 'TEXTAREA' ||
      e.target.isContentEditable
    ) {
      if (e.key === 'Escape') {
        e.target.blur();
        e.preventDefault();
      }
      return;
    }

    const handler = keyHandlers[e.key];
    if (handler) {
      e.preventDefault();
      handler(e);
    }
  });

  // ── Rendering Helpers ───────────────────────────
  function $(sel, parent) {
    return (parent || document).querySelector(sel);
  }

  function $$(sel, parent) {
    return [...(parent || document).querySelectorAll(sel)];
  }

  function el(tag, attrs, ...children) {
    const elem = document.createElement(tag);
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (k === 'className') elem.className = v;
        else if (k === 'onclick') elem.onclick = v;
        else if (k === 'innerHTML') elem.innerHTML = v;
        else if (k === 'style' && typeof v === 'object') {
          Object.assign(elem.style, v);
        } else if (k.startsWith('data')) {
          elem.setAttribute(k.replace(/([A-Z])/g, '-$1').toLowerCase(), v);
        } else elem.setAttribute(k, v);
      }
    }
    for (const child of children) {
      if (child == null) continue;
      if (typeof child === 'string') {
        elem.appendChild(document.createTextNode(child));
      } else if (Array.isArray(child)) {
        child.forEach((c) => c && elem.appendChild(c));
      } else {
        elem.appendChild(child);
      }
    }
    return elem;
  }

  function setMain(content) {
    const main = $('#main-content');
    main.innerHTML = '';
    if (typeof content === 'string') {
      main.innerHTML = content;
    } else {
      main.appendChild(content);
    }
  }

  function showLoading() {
    setMain(
      el('div', { className: 'loading' },
        el('div', { className: 'spinner' }),
        'Loading\u2026'
      )
    );
  }

  function showError(msg) {
    setMain(
      el('div', { className: 'empty-state' },
        el('h2', null, 'Error'),
        el('p', null, msg)
      )
    );
  }

  function setBreadcrumb(parts) {
    const bc = $('#breadcrumb');
    bc.innerHTML = '';
    parts.forEach((part, i) => {
      if (i > 0) bc.appendChild(el('span', null, '\u203A'));
      if (part.href) {
        const link = el('a', { href: part.href }, part.text);
        link.onclick = (e) => {
          e.preventDefault();
          navigate(part.href);
        };
        bc.appendChild(link);
      } else {
        bc.appendChild(el('span', { style: 'color:var(--text-primary)' }, part.text));
      }
    });
  }

  function showFooter(promptId, reviewStatus) {
    const footer = $('#review-footer');
    footer.className = 'review-footer visible';
    footer.innerHTML = '';
    state.promptId = promptId;

    const stats = el('div', { className: 'footer-stats' },
      reviewStatus ? `Review: ${reviewStatus}` : ''
    );

    const btnApprove = el('button', {
      className: 'btn btn-approve',
      onclick: () => doReview('approve'),
    }, 'Approve', el('span', { className: 'btn-key' }, 'a'));

    const btnSkip = el('button', {
      className: 'btn btn-skip',
      onclick: () => doReview('skip'),
    }, 'Skip', el('span', { className: 'btn-key' }, 's'));

    footer.append(stats, btnApprove, btnSkip);
  }

  function hideFooter() {
    const footer = $('#review-footer');
    footer.className = 'review-footer';
    footer.innerHTML = '';
    state.promptId = null;
  }

  async function doReview(action) {
    if (!state.promptId) return;
    try {
      await api.patch(`/prompts/${state.promptId}/review`, { action });
      onHashChange();
    } catch (e) {
      console.error('Review action failed:', e);
    }
  }

  // ── Format Helpers ──────────────────────────────
  function timeAgo(dateStr) {
    if (!dateStr) return '';
    const d = new Date(dateStr);
    const now = new Date();
    const sec = Math.floor((now - d) / 1000);
    if (sec < 0) return 'just now';
    if (sec < 60) return 'just now';
    if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
    if (sec < 86400) {
      const h = Math.floor(sec / 3600);
      const m = Math.floor((sec % 3600) / 60);
      return m > 0 ? `${h}h ${m}m ago` : `${h}h ago`;
    }
    if (sec < 172800) return 'yesterday';
    if (sec < 604800) return `${Math.floor(sec / 86400)}d ago`;
    return d.toLocaleDateString();
  }

  function formatDuration(seconds) {
    if (!seconds && seconds !== 0) return '';
    if (seconds < 60) return `${seconds}s`;
    if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
    const h = Math.floor(seconds / 3600);
    const m = Math.floor((seconds % 3600) / 60);
    return `${h}h ${m}m`;
  }

  function truncate(str, len) {
    if (!str) return '';
    return str.length > len ? str.slice(0, len) + '\u2026' : str;
  }

  function projectName(path) {
    if (!path) return 'Unknown';
    const parts = path.replace(/\/$/, '').split('/');
    return parts[parts.length - 1] || path;
  }

  function outcomeBadge(outcome) {
    if (!outcome) return null;
    if (outcome === 'all_passed' || outcome === 'success')
      return el('span', { className: 'badge badge-ok' }, 'passed');
    if (outcome === 'all_failed' || outcome === 'failure')
      return el('span', { className: 'badge badge-error' }, 'failed');
    if (outcome === 'partial_failure')
      return el('span', { className: 'badge badge-warn' }, 'partial');
    return el('span', { className: 'badge badge-muted' }, outcome);
  }

  function reviewBadge(status) {
    switch (status) {
      case 'approved':
        return el('span', { className: 'badge badge-ok' }, 'approved');
      case 'changes_requested':
        return el('span', { className: 'badge badge-error' }, 'changes');
      case 'skipped':
        return el('span', { className: 'badge badge-muted' }, 'skipped');
      default:
        return null;
    }
  }

  // ── List Nav Helpers ────────────────────────────
  function setupListNav(items, onSelect) {
    state.listItems = items;
    state.selectedIndex = 0;
    state.currentPage = 'list';
    updateListSelection();

    clearKeys();
    registerKeys({
      j: () => {
        if (state.selectedIndex < state.listItems.length - 1) {
          state.selectedIndex++;
          updateListSelection();
        }
      },
      k: () => {
        if (state.selectedIndex > 0) {
          state.selectedIndex--;
          updateListSelection();
        }
      },
      ArrowDown: () => keyHandlers.j(),
      ArrowUp: () => keyHandlers.k(),
      Enter: () => {
        if (state.listItems[state.selectedIndex]) {
          onSelect(state.listItems[state.selectedIndex]);
        }
      },
      '/': () => {
        const input = $('.filter-search');
        if (input) input.focus();
      },
    });
  }

  function updateListSelection() {
    const cards = $$('.prompt-card');
    cards.forEach((c, i) => {
      c.classList.toggle('selected', i === state.selectedIndex);
      if (i === state.selectedIndex) {
        c.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
      }
    });
  }

  // ══════════════════════════════════════════════════
  //  DASHBOARD PAGE
  // ══════════════════════════════════════════════════

  const dashState = {
    allPrompts: [],
    filtered: [],
    searchText: '',
    reviewFilter: 'all', // all | pending | reviewed
  };

  async function showDashboard() {
    state.currentPage = 'list';
    hideFooter();
    setBreadcrumb([]);
    showLoading();

    try {
      dashState.allPrompts = await api.get('/prompts');
    } catch (e) {
      showError('Failed to load prompts: ' + e.message);
      return;
    }

    renderDashboard();
  }

  function applyDashboardFilters() {
    let prompts = dashState.allPrompts;

    if (dashState.reviewFilter === 'pending') {
      prompts = prompts.filter(
        (p) => !p.review_status || p.review_status === 'pending' || p.review_status === 'in_review'
      );
    } else if (dashState.reviewFilter === 'reviewed') {
      prompts = prompts.filter(
        (p) =>
          p.review_status === 'approved' ||
          p.review_status === 'skipped' ||
          p.review_status === 'changes_requested'
      );
    }

    if (dashState.searchText) {
      const q = dashState.searchText.toLowerCase();
      prompts = prompts.filter(
        (p) =>
          (p.user_message || '').toLowerCase().includes(q) ||
          (p.project_path || '').toLowerCase().includes(q) ||
          (p.id || '').toLowerCase().includes(q)
      );
    }

    dashState.filtered = prompts;
    return prompts;
  }

  function renderDashboard() {
    const prompts = applyDashboardFilters();

    const container = el('div');

    // Header
    const header = el('div', { className: 'dashboard-header' },
      el('h1', null, 'What happened'),
      el('p', null, `${dashState.allPrompts.length} prompt${dashState.allPrompts.length !== 1 ? 's' : ''} across your projects`)
    );
    container.appendChild(header);

    // Filter bar
    const filterBar = el('div', { className: 'filter-bar' });

    const filters = [
      { key: 'all', label: 'All' },
      { key: 'pending', label: 'Needs review' },
      { key: 'reviewed', label: 'Reviewed' },
    ];

    filters.forEach((f) => {
      const chip = el('div', {
        className: 'filter-chip' + (dashState.reviewFilter === f.key ? ' active' : ''),
        onclick: () => {
          dashState.reviewFilter = f.key;
          renderDashboard();
        },
      }, f.label);
      filterBar.appendChild(chip);
    });

    const searchInput = el('input', {
      className: 'filter-search',
      type: 'text',
      placeholder: 'Search prompts\u2026  /',
    });
    searchInput.value = dashState.searchText;
    searchInput.addEventListener('input', () => {
      dashState.searchText = searchInput.value;
      renderDashboard();
    });
    filterBar.appendChild(searchInput);

    container.appendChild(filterBar);

    // Group by project
    if (prompts.length === 0) {
      container.appendChild(
        el('div', { className: 'empty-state' },
          el('h2', null, 'No prompts found'),
          el('p', null, dashState.searchText ? 'Try a different search.' : 'Ingest some sessions to get started.')
        )
      );
      setMain(container);
      clearKeys();
      return;
    }

    const groups = new Map();
    prompts.forEach((p) => {
      const key = p.project_path || 'Unknown';
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(p);
    });

    // Flat list for keyboard nav
    const flatItems = [];

    for (const [project, items] of groups) {
      const groupEl = el('div', { className: 'project-group' });

      const groupHeader = el('div', { className: 'project-group-header' },
        el('span', { className: 'project-group-name' }, projectName(project)),
        el('span', { className: 'project-group-count' }, `${items.length} prompt${items.length !== 1 ? 's' : ''}`)
      );
      groupEl.appendChild(groupHeader);

      const listEl = el('div', { className: 'prompt-list' });

      items.forEach((p) => {
        const card = renderPromptCard(p);
        listEl.appendChild(card);
        flatItems.push(p);
      });

      groupEl.appendChild(listEl);
      container.appendChild(groupEl);
    }

    setMain(container);

    setupListNav(flatItems, (p) => {
      navigate(`#/prompts/${p.id}`);
    });
  }

  function renderPromptCard(p) {
    const card = el('div', { className: 'prompt-card', onclick: () => navigate(`#/prompts/${p.id}`) });

    const body = el('div', { className: 'prompt-card-body' });

    body.appendChild(
      el('div', { className: 'prompt-card-message' }, truncate(p.user_message || '(no message)', 120))
    );

    const meta = el('div', { className: 'prompt-card-meta' });

    // Task counts
    if (p.task_count > 0) {
      const taskText = p.tasks_failed > 0
        ? `${p.tasks_completed}/${p.task_count} tasks, ${p.tasks_failed} failed`
        : `${p.tasks_completed}/${p.task_count} tasks`;
      meta.appendChild(el('span', null, taskText));
    }

    // Sessions
    if (p.session_count > 0) {
      meta.appendChild(el('span', null, `${p.session_count} session${p.session_count !== 1 ? 's' : ''}`));
    }

    // Files changed
    if (p.total_files_changed > 0) {
      meta.appendChild(el('span', null, `${p.total_files_changed} files`));
    }

    // Duration
    if (p.duration_seconds) {
      meta.appendChild(el('span', null, formatDuration(p.duration_seconds)));
    }

    // Outcome badge
    const ob = outcomeBadge(p.outcome);
    if (ob) meta.appendChild(ob);

    // Review badge
    const rb = reviewBadge(p.review_status);
    if (rb) meta.appendChild(rb);

    // Git commit indicator
    if (p.has_git_commit) {
      meta.appendChild(el('span', { className: 'badge badge-info' }, 'committed'));
    }

    body.appendChild(meta);
    card.appendChild(body);

    // Time
    card.appendChild(
      el('div', { className: 'prompt-card-time' }, timeAgo(p.started_at))
    );

    return card;
  }

  // ══════════════════════════════════════════════════
  //  CONVERSATION VIEW
  // ══════════════════════════════════════════════════

  async function showConversation(id) {
    state.currentPage = 'conversation';
    state.promptId = id;
    showLoading();

    let prompt, conversation, sessions;
    try {
      [prompt, conversation, sessions] = await Promise.all([
        api.get(`/prompts/${id}`),
        api.get(`/prompts/${id}/conversation`),
        api.get(`/prompts/${id}/sessions`).catch(() => []),
      ]);
    } catch (e) {
      showError('Failed to load conversation: ' + e.message);
      return;
    }

    setBreadcrumb([
      { text: 'Dashboard', href: '#/' },
      { text: truncate(prompt.user_message || 'Prompt', 40) },
    ]);

    renderConversation(prompt, conversation, sessions);
    showFooter(id, prompt.review_status);

    clearKeys();
    registerKeys({
      Escape: () => {
        hideFooter();
        navigate('#/');
      },
      a: () => doReview('approve'),
      s: () => doReview('skip'),
    });
  }

  function renderConversation(prompt, conversation, sessions) {
    const layout = el('div', { className: 'conversation-layout' });

    // Main column
    const main = el('div', { className: 'conversation-main' });

    // Prompt header
    const header = el('div', { className: 'prompt-header' });
    header.appendChild(el('div', { className: 'prompt-header-message' }, prompt.user_message || '(no message)'));

    const headerMeta = el('div', { className: 'prompt-header-meta' });
    if (prompt.project_path) {
      headerMeta.appendChild(el('span', { className: 'mono' }, projectName(prompt.project_path)));
    }
    if (prompt.started_at) {
      headerMeta.appendChild(el('span', null, timeAgo(prompt.started_at)));
    }
    if (prompt.duration_seconds) {
      headerMeta.appendChild(el('span', null, formatDuration(prompt.duration_seconds)));
    }
    if (prompt.session_count > 0) {
      headerMeta.appendChild(el('span', null, `${prompt.session_count} session${prompt.session_count !== 1 ? 's' : ''}`));
    }
    const ob = outcomeBadge(prompt.outcome);
    if (ob) headerMeta.appendChild(ob);
    const rb = reviewBadge(prompt.review_status);
    if (rb) headerMeta.appendChild(rb);

    header.appendChild(headerMeta);
    main.appendChild(header);

    // Timeline
    const timeline = el('div', { className: 'timeline' });

    if (!conversation || conversation.length === 0) {
      timeline.appendChild(
        el('div', { className: 'empty-state' },
          el('h2', null, 'No conversation data'),
          el('p', null, 'This prompt has no timeline entries.')
        )
      );
    } else {
      conversation.forEach((entry) => {
        const entryEl = renderTimelineEntry(entry);
        if (entryEl) timeline.appendChild(entryEl);
      });
    }

    main.appendChild(timeline);
    layout.appendChild(main);

    // Sidebar
    const sidebar = renderSidebar(prompt, sessions);
    layout.appendChild(sidebar);

    setMain(layout);
  }

  function renderTimelineEntry(entry) {
    switch (entry.type) {
      case 'message':
        return renderMessage(entry);
      case 'snapshot':
        return renderSnapshot(entry);
      case 'git_commit':
        return renderGitCommit(entry);
      default:
        return null;
    }
  }

  function renderMessage(msg) {
    const isUser = msg.role === 'user' || msg.role === 'human';
    const wrapper = el('div', { className: `msg ${isUser ? 'msg-user' : 'msg-assistant'}` });

    // Role label
    wrapper.appendChild(el('div', { className: 'msg-role' }, isUser ? 'You' : 'Assistant'));

    // Compact summary label
    if (msg.is_compact_summary) {
      wrapper.appendChild(el('span', { className: 'msg-compact-label' }, 'summary'));
    }

    // Message text
    if (msg.text) {
      const textEl = el('div', { className: 'msg-text' });
      textEl.appendChild(document.createTextNode(msg.text));
      wrapper.appendChild(textEl);
    }

    // Tool calls
    if (msg.tool_calls && msg.tool_calls.length > 0) {
      const toolsEl = el('div', { className: 'tool-calls' });
      msg.tool_calls.forEach((tc) => {
        toolsEl.appendChild(renderToolCall(tc));
      });
      wrapper.appendChild(toolsEl);
    }

    // Timestamp
    if (msg.timestamp) {
      wrapper.appendChild(el('div', { className: 'msg-timestamp' }, timeAgo(msg.timestamp)));
    }

    return wrapper;
  }

  function renderToolCall(tc) {
    const container = el('div', { className: 'tool-call' });

    const name = tc.name || tc.tool_name || 'tool';
    const summary = toolCallSummary(tc);

    const chevron = el('span', { className: 'tool-call-chevron' }, '\u25B6');
    const headerEl = el('div', { className: 'tool-call-header' },
      chevron,
      el('span', { className: 'tool-call-name' }, name),
      el('span', { className: 'tool-call-summary' }, summary)
    );

    const bodyContent = tc.input || tc.arguments || tc.result || '';
    const bodyText = typeof bodyContent === 'string' ? bodyContent : JSON.stringify(bodyContent, null, 2);
    const bodyEl = el('div', { className: 'tool-call-body' }, bodyText);

    headerEl.onclick = () => {
      chevron.classList.toggle('open');
      bodyEl.classList.toggle('open');
    };

    container.appendChild(headerEl);
    container.appendChild(bodyEl);

    return container;
  }

  function toolCallSummary(tc) {
    const name = tc.name || tc.tool_name || '';
    const input = tc.input || tc.arguments || {};

    if (name.includes('Read') && input.file_path) {
      return input.file_path;
    }
    if (name.includes('Edit') && input.file_path) {
      return input.file_path;
    }
    if (name.includes('Write') && input.file_path) {
      return input.file_path;
    }
    if (name.includes('Bash') && input.command) {
      return truncate(input.command, 60);
    }
    if (name.includes('Grep') && input.pattern) {
      return `/${input.pattern}/`;
    }
    if (name.includes('Glob') && input.pattern) {
      return input.pattern;
    }
    if (typeof input === 'string') {
      return truncate(input, 60);
    }
    return '';
  }

  function renderSnapshot(snap) {
    const frag = document.createDocumentFragment();

    const marker = el('div', { className: 'snapshot-marker' });

    marker.appendChild(el('span', { className: 'snapshot-icon' }, '\u25C6'));

    const info = el('div', { className: 'snapshot-info' });

    const desc = snap.description || snap.task_name || 'snapshot';
    info.appendChild(el('div', { className: 'snapshot-desc' }, desc));

    const statsLine = el('div', { className: 'snapshot-stats' });
    if (snap.files && snap.files.length > 0) {
      statsLine.appendChild(el('span', null, `${snap.files.length} file${snap.files.length !== 1 ? 's' : ''}`));
    }
    if (snap.lines_added > 0) {
      statsLine.appendChild(document.createTextNode(' '));
      statsLine.appendChild(el('span', { className: 'text-green' }, `+${snap.lines_added}`));
    }
    if (snap.lines_removed > 0) {
      statsLine.appendChild(document.createTextNode(' '));
      statsLine.appendChild(el('span', { className: 'text-red' }, `-${snap.lines_removed}`));
    }
    if (snap.timestamp) {
      statsLine.appendChild(document.createTextNode(' \u00B7 ' + timeAgo(snap.timestamp)));
    }
    info.appendChild(statsLine);

    marker.appendChild(info);

    const chevron = el('span', { className: 'snapshot-chevron' }, '\u25B6');
    marker.appendChild(chevron);

    // File list (hidden by default)
    const fileList = el('div', { className: 'snapshot-files' });
    if (snap.files && snap.files.length > 0) {
      snap.files.forEach((f) => {
        const fileName = typeof f === 'string' ? f : (f.path || f.name || '');
        const fileStats = typeof f === 'object' ? f : null;
        const fileEl = el('div', { className: 'snapshot-file' });
        fileEl.appendChild(el('span', { className: 'snapshot-file-path' }, fileName));
        if (fileStats && (fileStats.lines_added || fileStats.lines_removed)) {
          fileEl.appendChild(
            el('span', { className: 'snapshot-file-stats' },
              `+${fileStats.lines_added || 0} -${fileStats.lines_removed || 0}`)
          );
        }
        fileList.appendChild(fileEl);
      });
    }

    marker.onclick = () => {
      chevron.classList.toggle('open');
      fileList.classList.toggle('open');
    };

    frag.appendChild(marker);
    frag.appendChild(fileList);

    // Return a wrapper div since we can't return a fragment from the timeline renderer
    const wrapper = el('div');
    wrapper.appendChild(marker);
    wrapper.appendChild(fileList);
    return wrapper;
  }

  function renderGitCommit(commit) {
    const marker = el('div', { className: 'commit-marker' });

    marker.appendChild(el('span', { className: 'commit-icon' }, '\u25CF'));

    const info = el('div', { className: 'commit-info' });
    if (commit.sha) {
      info.appendChild(el('div', { className: 'commit-sha' }, commit.sha.slice(0, 8)));
    }
    info.appendChild(el('div', { className: 'commit-message' }, commit.message || 'git commit'));
    marker.appendChild(info);

    if (commit.timestamp) {
      marker.appendChild(el('div', { className: 'commit-time' }, timeAgo(commit.timestamp)));
    }

    return marker;
  }

  function renderSidebar(prompt, sessions) {
    const sidebar = el('div', { className: 'conversation-sidebar' });

    // Tasks panel
    if (prompt.tasks && prompt.tasks.length > 0) {
      const panel = el('div', { className: 'sidebar-panel' });
      const title = el('div', { className: 'sidebar-title' },
        el('span', null, `Tasks (${prompt.tasks.length})`),
      );
      panel.appendChild(title);

      const list = el('ul', { className: 'task-list' });
      prompt.tasks.forEach((t) => {
        const statusClass = t.status === 'completed' ? 'completed'
          : t.status === 'failed' ? 'failed'
          : t.status === 'running' ? 'running'
          : 'pending';
        const item = el('li', { className: 'task-item' },
          el('span', { className: `task-status ${statusClass}` }),
          el('span', { className: 'task-name' }, t.name || t.description || 'Task')
        );
        list.appendChild(item);
      });
      panel.appendChild(list);
      sidebar.appendChild(panel);
    }

    // Sessions panel
    if (sessions && sessions.length > 0) {
      const panel = el('div', { className: 'sidebar-panel session-list-sidebar' });
      const title = el('div', { className: 'sidebar-title' },
        el('span', null, `Sessions (${sessions.length})`),
      );
      panel.appendChild(title);

      sessions.forEach((s) => {
        const item = el('div', { className: 'session-item' },
          el('span', { className: 'mono' }, truncate(s.id || '', 12)),
          el('span', null, s.session_type || ''),
          el('span', { className: 'text-muted' }, timeAgo(s.started_at))
        );
        if (s.id) {
          item.style.cursor = 'pointer';
          item.onclick = () => navigate(`#/sessions/${s.id}`);
        }
        panel.appendChild(item);
      });

      sidebar.appendChild(panel);
    }

    // Prompt details panel
    const detailPanel = el('div', { className: 'sidebar-panel' + (sidebar.children.length > 0 ? ' session-list-sidebar' : '') });
    const detailTitle = el('div', { className: 'sidebar-title' },
      el('span', null, 'Details'),
    );
    detailPanel.appendChild(detailTitle);

    const details = el('div', { style: 'padding:10px 14px;font-size:12px;color:var(--text-secondary);display:flex;flex-direction:column;gap:6px' });

    if (prompt.project_path) {
      details.appendChild(el('div', null,
        el('span', { className: 'text-muted' }, 'Project: '),
        el('span', { className: 'mono' }, projectName(prompt.project_path))
      ));
    }
    if (prompt.prompt_type) {
      details.appendChild(el('div', null,
        el('span', { className: 'text-muted' }, 'Type: '),
        el('span', null, prompt.prompt_type)
      ));
    }
    if (prompt.started_at) {
      details.appendChild(el('div', null,
        el('span', { className: 'text-muted' }, 'Started: '),
        el('span', null, new Date(prompt.started_at).toLocaleString())
      ));
    }
    if (prompt.ended_at) {
      details.appendChild(el('div', null,
        el('span', { className: 'text-muted' }, 'Ended: '),
        el('span', null, new Date(prompt.ended_at).toLocaleString())
      ));
    }
    if (prompt.duration_seconds) {
      details.appendChild(el('div', null,
        el('span', { className: 'text-muted' }, 'Duration: '),
        el('span', null, formatDuration(prompt.duration_seconds))
      ));
    }
    if (prompt.total_files_changed) {
      details.appendChild(el('div', null,
        el('span', { className: 'text-muted' }, 'Files changed: '),
        el('span', null, String(prompt.total_files_changed))
      ));
    }
    if (prompt.unexplained_count) {
      details.appendChild(el('div', null,
        el('span', { className: 'text-muted' }, 'Unexplained: '),
        el('span', { className: 'text-amber' }, String(prompt.unexplained_count))
      ));
    }

    detailPanel.appendChild(details);
    sidebar.appendChild(detailPanel);

    return sidebar;
  }

  // ══════════════════════════════════════════════════
  //  SESSION DETAIL (backward compat)
  // ══════════════════════════════════════════════════

  async function showSession(id) {
    state.currentPage = 'session';
    showLoading();

    try {
      const session = await api.get(`/sessions/${id}`);
      setBreadcrumb([
        { text: 'Dashboard', href: '#/' },
        { text: `Session ${truncate(id, 12)}` },
      ]);

      const container = el('div');
      container.appendChild(el('div', { className: 'prompt-header' },
        el('div', { className: 'prompt-header-message' }, `Session: ${id}`),
        el('div', { className: 'prompt-header-meta' },
          session.project_path ? el('span', { className: 'mono' }, projectName(session.project_path)) : null,
          session.started_at ? el('span', null, timeAgo(session.started_at)) : null,
          session.session_type ? el('span', null, session.session_type) : null
        )
      ));

      // Display messages if available
      if (session.messages && session.messages.length > 0) {
        const timeline = el('div', { className: 'timeline' });
        session.messages.forEach((msg) => {
          const msgEl = renderMessage(msg);
          if (msgEl) timeline.appendChild(msgEl);
        });
        container.appendChild(timeline);
      } else {
        container.appendChild(
          el('div', { className: 'empty-state' },
            el('h2', null, 'Session data'),
            el('p', null, 'Raw session detail view.'),
            el('pre', { style: 'text-align:left;max-width:800px;margin:16px auto;overflow:auto;padding:16px;background:var(--bg-code);border-radius:var(--radius-sm);font-size:12px;font-family:var(--font-mono)' },
              JSON.stringify(session, null, 2)
            )
          )
        );
      }

      setMain(container);
      hideFooter();

      clearKeys();
      registerKeys({
        Escape: () => navigate('#/'),
      });
    } catch (e) {
      showError('Failed to load session: ' + e.message);
    }
  }

  // ══════════════════════════════════════════════════
  //  REVIEW MODE — pre-push author surface
  //
  //  Renders the scoped pre-push review UI when the SPA loads at
  //  `/review/current`. Consumes ReviewCurrentResponse from
  //  `GET /api/review/current` (contract pinned in gurgeh-schema).
  //
  //  Distinct from the dashboard hash router: review mode does not
  //  participate in hash routing and is selected purely by
  //  window.location.pathname at boot time.
  // ══════════════════════════════════════════════════

  const TASK_STATUS_LABELS = {
    completed: 'Completed',
    in_progress: 'In Progress',
    pending: 'Pending',
    failed: 'Failed',
    unknown: 'Unknown',
  };

  function taskStatusLabel(status) {
    if (!status) return TASK_STATUS_LABELS.unknown;
    return TASK_STATUS_LABELS[status] || TASK_STATUS_LABELS.unknown;
  }

  function showReviewToast(message) {
    // Lightweight ephemeral confirmation. No state change — pure UI feedback
    // for the wedge's "Mark understood" placeholder.
    const existing = document.querySelector('.review-toast');
    if (existing) existing.remove();
    const toast = el('div', { className: 'review-toast' }, message);
    document.body.appendChild(toast);
    setTimeout(() => toast.classList.add('review-toast-visible'), 10);
    setTimeout(() => {
      toast.classList.remove('review-toast-visible');
      setTimeout(() => toast.remove(), 300);
    }, 1800);
  }

  function renderReviewFile(file) {
    const added = file.lines_added || 0;
    const removed = file.lines_removed || 0;
    return el('li', { className: 'review-file' },
      el('span', { className: 'review-file-path mono' }, file.path),
      el('span', { className: 'review-file-stats' },
        el('span', { className: 'review-file-added' }, `+${added}`),
        el('span', { className: 'review-file-removed' }, `-${removed}`)
      ),
      file.rationale
        ? el('div', { className: 'review-file-rationale' }, file.rationale)
        : null
    );
  }

  function renderReviewTask(task) {
    const status = (task.status || 'unknown').toLowerCase();
    return el('li', { className: `review-task review-task-${status}` },
      el('span', { className: `review-task-status review-task-status-${status}` },
        taskStatusLabel(status)
      ),
      el('span', { className: 'review-task-name' }, task.name || '(untitled task)'),
      task.files && task.files.length
        ? el('span', { className: 'review-task-filecount' },
            `${task.files.length} file${task.files.length === 1 ? '' : 's'}`)
        : null
    );
  }

  function renderReviewPrompt(prompt) {
    const wrapper = el('section', { className: 'review-prompt' });

    // Original user prompt — preserve formatting via <pre>.
    wrapper.appendChild(
      el('div', { className: 'review-prompt-header' },
        el('h2', { className: 'review-section-heading' }, 'Original prompt'),
        prompt.started_at
          ? el('span', { className: 'review-prompt-time' }, timeAgo(prompt.started_at))
          : null
      )
    );
    wrapper.appendChild(
      el('pre', { className: 'review-prompt-message' }, prompt.user_message || '')
    );

    // Tasks
    if (prompt.tasks && prompt.tasks.length) {
      wrapper.appendChild(
        el('h3', { className: 'review-section-heading' }, 'Tasks')
      );
      const taskList = el('ul', { className: 'review-task-list' });
      prompt.tasks.forEach((t) => taskList.appendChild(renderReviewTask(t)));
      wrapper.appendChild(taskList);
    }

    // Files changed
    if (prompt.files && prompt.files.length) {
      wrapper.appendChild(
        el('h3', { className: 'review-section-heading' }, 'Files changed')
      );
      const fileList = el('ul', { className: 'review-file-list' });
      prompt.files.forEach((f) => fileList.appendChild(renderReviewFile(f)));
      wrapper.appendChild(fileList);
    }

    return wrapper;
  }

  function renderReviewActionBar(promptIds) {
    // Two action buttons per the design doc:
    //  - "Mark understood": no-op placeholder — small toast for feedback.
    //  - "Run gurgeh commit": shows a copyable command sequence in a
    //    popover. NO in-browser action — the engineer copies and runs it.
    const promptArg = promptIds && promptIds.length === 1 ? promptIds[0] : null;
    const cmdLines = [
      promptArg
        ? `gurgeh commit --prompt ${promptArg} --per-task`
        : 'gurgeh commit --per-task',
      'git push',
      'gurgeh mr-update',
    ];

    let popover = null;

    function closePopover() {
      if (popover) {
        popover.remove();
        popover = null;
      }
    }

    function togglePopover(anchor) {
      if (popover) {
        closePopover();
        return;
      }
      popover = el('div', { className: 'review-cmd-popover' },
        el('div', { className: 'review-cmd-popover-title' },
          'Copy and run in your terminal:'),
        el('pre', { className: 'review-cmd-popover-block' },
          cmdLines.join('\n')
        ),
        el('button', {
          className: 'btn btn-small',
          onclick: async () => {
            try {
              await navigator.clipboard.writeText(cmdLines.join('\n'));
              showReviewToast('Commands copied');
            } catch (e) {
              showReviewToast('Copy failed — select manually');
            }
          },
        }, 'Copy'),
        el('button', {
          className: 'btn btn-small btn-secondary',
          onclick: closePopover,
        }, 'Close')
      );
      anchor.parentElement.appendChild(popover);
    }

    const markUnderstood = el('button', {
      className: 'btn btn-approve review-action-mark-understood',
      onclick: () => showReviewToast('Marked understood (placeholder — no state change yet)'),
    }, 'Mark understood');

    const runCommit = el('button', {
      className: 'btn review-action-run-commit',
      onclick: (e) => togglePopover(e.currentTarget),
    }, 'Run gurgeh commit');

    return el('div', { className: 'review-action-bar' },
      markUnderstood,
      runCommit
    );
  }

  function renderReviewMrPreview(markdown) {
    return el('section', { className: 'review-mr-preview' },
      el('h2', { className: 'review-section-heading' }, 'Proposed MR description'),
      el('p', { className: 'review-mr-preview-help text-muted' },
        'Preview of the description Gurgeh will inject into your GitLab MR.'),
      el('pre', { className: 'review-mr-preview-body' }, markdown || '')
    );
  }

  function renderReviewEmptyState() {
    return el('div', { className: 'review-empty-state empty-state' },
      el('h2', null, 'Nothing to review'),
      el('p', null,
        "No agent work since your last git commit. If you've been using " +
        "Cursor or Claude Code, run "),
      el('pre', { className: 'review-empty-state-cmd' }, 'gurgeh ingest'),
      el('p', null, 'and refresh.')
    );
  }

  function renderReviewScopeBanner(scope) {
    if (!scope) return null;
    const branchText = scope.current_branch
      ? `${scope.current_branch} → ${scope.upstream_ref}`
      : scope.upstream_ref;
    return el('div', { className: 'review-scope-banner' },
      el('span', { className: 'review-scope-label' }, 'Scope:'),
      el('span', { className: 'mono' }, branchText),
      typeof scope.unpushed_commits === 'number'
        ? el('span', { className: 'review-scope-commits' },
            `${scope.unpushed_commits} unpushed commit${scope.unpushed_commits === 1 ? '' : 's'}`)
        : null
    );
  }

  async function showReviewMode() {
    state.currentPage = 'review';
    hideFooter();
    setBreadcrumb([{ text: 'Review (current)' }]);
    showLoading();
    clearKeys();

    let resp;
    try {
      // Calls GET /api/review/current — the API contract pinned in
      // gurgeh-schema as ReviewCurrentResponse.
      resp = await api.get('/review/current');
    } catch (e) {
      showError('Failed to load review: ' + e.message);
      return;
    }

    renderReviewMode(resp);
  }

  function renderReviewMode(resp) {
    const container = el('div', { className: 'review-mode' });

    container.appendChild(
      el('div', { className: 'review-mode-header' },
        el('h1', null, 'Pre-push review'),
        el('p', { className: 'text-muted' },
          'Everything your agent did since your last git commit.')
      )
    );

    const scopeBanner = renderReviewScopeBanner(resp.scope);
    if (scopeBanner) container.appendChild(scopeBanner);

    const prompts = (resp && resp.prompts) || [];
    if (prompts.length === 0) {
      container.appendChild(renderReviewEmptyState());
      setMain(container);
      return;
    }

    const promptIds = [];
    prompts.forEach((p) => {
      if (p.id) promptIds.push(p.id);
      container.appendChild(renderReviewPrompt(p));
    });

    container.appendChild(renderReviewMrPreview(resp.proposed_mr_description));
    container.appendChild(renderReviewActionBar(promptIds));

    setMain(container);
  }

  function isReviewModePath() {
    // Detection: review mode is selected purely by URL pathname.
    // The CLI opens `/review/current`; the dashboard lives at `/`.
    return typeof window !== 'undefined'
      && window.location
      && window.location.pathname === '/review/current';
  }

  // ══════════════════════════════════════════════════
  //  ROUTES
  // ══════════════════════════════════════════════════

  route('/', () => showDashboard());
  route('/prompts/:id', ({ id }) => showConversation(id));
  route('/sessions/:id', ({ id }) => showSession(id));

  // ── Boot ────────────────────────────────────────
  if (isReviewModePath()) {
    // Review mode: bypass the hash router. Dashboard hash links from
    // breadcrumbs etc. still work because browsers will navigate to `/`
    // (which serves the SPA + dashboard) when followed.
    showReviewMode();
  } else {
    window.addEventListener('hashchange', onHashChange);
    onHashChange();
  }
})();
