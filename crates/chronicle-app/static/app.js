// Chronicle — Frontend Shell
// Hash-based SPA router, keyboard nav, API client

(function () {
  'use strict';

  // ── API Client ──────────────────────────────────
  const api = {
    async get(path) {
      const res = await fetch(`/api${path}`);
      if (!res.ok) throw new Error(`${res.status} ${res.statusText}`);
      return res.json();
    },
    async patch(path, body) {
      const res = await fetch(`/api${path}`, {
        method: 'PATCH',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });
      if (!res.ok) throw new Error(`${res.status} ${res.statusText}`);
      return res.json();
    },
  };

  // ── Router ──────────────────────────────────────
  const routes = [];

  function route(pattern, handler) {
    // Convert "/runs/:id" to regex with named groups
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
      // Force re-render even if hash unchanged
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
          params[name] = m[i + 1];
        });
        r.handler(params);
        return;
      }
    }

    // Fallback: show run list
    navigate('#/');
  }

  // ── State ───────────────────────────────────────
  const state = {
    currentPage: null,  // 'list' | 'run' | 'session'
    selectedIndex: 0,   // keyboard nav index in lists
    listItems: [],      // current list items for keyboard nav
    activeTab: 0,       // current tab index in detail views
    tabCount: 0,        // number of tabs in current view
    runId: null,        // current run id for review actions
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
    // Don't intercept when typing in inputs
    if (
      e.target.tagName === 'INPUT' ||
      e.target.tagName === 'TEXTAREA' ||
      e.target.isContentEditable
    ) {
      // Escape blurs input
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
        else if (k.startsWith('data')) elem.setAttribute(k.replace(/([A-Z])/g, '-$1').toLowerCase(), v);
        else elem.setAttribute(k, v);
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

  function showPromptModal(title, text) {
    const overlay = el('div', {
      style: 'position:fixed;inset:0;background:rgba(0,0,0,0.5);z-index:1000;display:flex;align-items:center;justify-content:center;padding:24px',
      onclick: (e) => { if (e.target === overlay) overlay.remove(); },
    });
    const panel = el('div', {
      style: 'background:var(--bg-card);border:var(--border-width) solid var(--border);border-radius:var(--radius);max-width:800px;width:100%;max-height:80vh;display:flex;flex-direction:column;box-shadow:0 8px 32px rgba(0,0,0,0.3)',
    });
    const header = el('div', {
      style: 'display:flex;align-items:center;justify-content:space-between;padding:12px 16px;border-bottom:var(--border-width) solid var(--border)',
    });
    header.appendChild(el('strong', { style: 'font-size:14px' }, title));
    const closeBtn = el('button', {
      className: 'btn btn-sm',
      style: 'font-size:12px;padding:2px 10px',
      onclick: () => overlay.remove(),
    }, 'Close');
    header.appendChild(closeBtn);
    panel.appendChild(header);
    const body = el('div', {
      style: 'padding:16px;overflow-y:auto;white-space:pre-wrap;word-break:break-word;font-size:13px;line-height:1.5',
    }, text);
    panel.appendChild(body);
    overlay.appendChild(panel);
    document.body.appendChild(overlay);
    // Close on Escape
    const onKey = (e) => { if (e.key === 'Escape') { overlay.remove(); document.removeEventListener('keydown', onKey); } };
    document.addEventListener('keydown', onKey);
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
        'Loading…'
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
      if (i > 0) bc.appendChild(el('span', null, '›'));
      if (part.href) {
        const link = el('a', { href: part.href }, part.text);
        link.onclick = (e) => {
          e.preventDefault();
          navigate(part.href);
        };
        bc.appendChild(link);
      } else {
        bc.appendChild(el('span', { className: 'text-primary' }, part.text));
      }
    });
  }

  function setTabBar(tabs, activeIndex, onSwitch) {
    const bar = $('#tab-bar');
    bar.innerHTML = '';
    bar.style.display = tabs.length ? 'flex' : 'none';

    state.tabCount = tabs.length;
    state.activeTab = activeIndex;

    tabs.forEach((tab, i) => {
      const tabEl = el(
        'div',
        {
          className: 'tab' + (i === activeIndex ? ' active' : ''),
          onclick: () => onSwitch(i),
        },
        tab.label,
        el('span', { className: 'tab-key' }, String(i + 1))
      );
      bar.appendChild(tabEl);
    });
  }

  function showFooter(runId, reviewStatus) {
    const footer = $('#review-footer');
    footer.className = 'review-footer visible';
    footer.innerHTML = '';
    state.runId = runId;

    const stats = el('div', { className: 'footer-stats' },
      reviewStatus
        ? `Review: ${reviewStatus}`
        : ''
    );

    const btnApprove = el('button', {
      className: 'btn btn-approve',
      onclick: () => doReview('approve'),
    }, 'Approve Run', el('span', { className: 'btn-key' }, 'a'));

    const btnPassing = el('button', {
      className: 'btn btn-approve-passing',
      onclick: () => doReview('approve-passing'),
    }, 'Approve Passing', el('span', { className: 'btn-key' }, 'p'));

    const btnChanges = el('button', {
      className: 'btn btn-changes',
      onclick: () => doReview('flag'),
    }, 'Request Changes', el('span', { className: 'btn-key' }, 'x'));

    const btnSkip = el('button', {
      className: 'btn',
      onclick: () => doReview('skip'),
    }, 'Skip', el('span', { className: 'btn-key' }, 's'));

    footer.append(stats, btnApprove, btnPassing, btnChanges, btnSkip);
  }

  function hideFooter() {
    const footer = $('#review-footer');
    footer.className = 'review-footer';
    footer.innerHTML = '';
    state.runId = null;
  }

  async function doReview(action) {
    if (!state.runId) return;
    try {
      if (action === 'approve-passing') {
        await api.patch(`/runs/${state.runId}/approve-passing`, { action: 'approve' });
      } else {
        await api.patch(`/runs/${state.runId}/review`, { action });
      }
      // Refresh current view
      onHashChange();
    } catch (e) {
      console.error('Review action failed:', e);
    }
  }

  // ── List keyboard nav helpers ───────────────────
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
    const cards = $$('.run-card, .session-card');
    cards.forEach((c, i) => {
      c.classList.toggle('selected', i === state.selectedIndex);
      if (i === state.selectedIndex) {
        c.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
      }
    });
  }

  function setupDetailNav(tabSwitcher) {
    clearKeys();
    registerKeys({
      Escape: () => navigate('#/'),
      a: () => doReview('approve'),
      p: () => doReview('approve-passing'),
      x: () => doReview('flag'),
      s: () => doReview('skip'),
    });

    // Number keys for tabs
    for (let i = 1; i <= 5; i++) {
      registerKeys({
        [String(i)]: () => {
          if (i <= state.tabCount) tabSwitcher(i - 1);
        },
      });
    }
  }

  // ── Format Helpers ──────────────────────────────
  function timeAgo(dateStr) {
    const d = new Date(dateStr);
    const now = new Date();
    const sec = Math.floor((now - d) / 1000);
    if (sec < 60) return 'just now';
    if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
    if (sec < 86400) {
      const h = Math.floor(sec / 3600);
      const m = Math.floor((sec % 3600) / 60);
      return m > 0 ? `${h}h ${m}m ago` : `${h}h ago`;
    }
    if (sec < 604800) return `${Math.floor(sec / 86400)}d ago`;
    return d.toLocaleDateString();
  }

  function formatDuration(seconds) {
    if (seconds < 60) return `${seconds}s`;
    if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
    const h = Math.floor(seconds / 3600);
    const m = Math.floor((seconds % 3600) / 60);
    return `${h}h ${m}m`;
  }

  function runTypeIcon(type) {
    switch (type) {
      case 'ralph_loop': return '⟳';
      case 'agent_team': return '◆';
      case 'interactive': return '●';
      case 'manual': return '○';
      default: return '●';
    }
  }

  function runTypeLabel(type) {
    switch (type) {
      case 'ralph_loop': return 'Ralph Loop';
      case 'agent_team': return 'Agent Team';
      case 'interactive': return 'Interactive';
      case 'manual': return 'Manual';
      default: return type;
    }
  }

  function outcomeBadge(outcome, passed, failed) {
    if (outcome === 'all_passed')
      return el('span', { className: 'badge badge-ok' }, 'all passed');
    if (outcome === 'all_failed')
      return el('span', { className: 'badge badge-error' }, 'all failed');
    if (outcome === 'partial_failure')
      return el('span', { className: 'badge badge-warn' },
        `${passed} passed, ${failed} failed`);
    return el('span', { className: 'badge badge-muted' }, outcome);
  }

  function reviewBadge(status) {
    switch (status) {
      case 'approved':
        return el('span', { className: 'badge badge-ok' }, 'approved');
      case 'changes_requested':
        return el('span', { className: 'badge badge-error' }, 'changes requested');
      case 'skipped':
        return el('span', { className: 'badge badge-muted' }, 'skipped');
      case 'in_review':
        return el('span', { className: 'badge badge-info' }, 'in review');
      default:
        return el('span', { className: 'badge badge-info' }, 'pending');
    }
  }

  // ── Run List Page (Task 2.4) ─────────────────────
  const listState = {
    allRuns: [],
    filtered: [],
    reviewTab: 'all',       // all | needs_review | reviewed
    typeFilter: 'all',      // all | interactive | ralph_loop | agent_team
    outcomeFilter: 'all',   // all | passed | failed | mixed
    sortBy: 'started_at',
    sortOrder: 'desc',
    searchText: '',
  };

  function applyFilters() {
    let runs = listState.allRuns;

    // Review tab
    if (listState.reviewTab === 'needs_review') {
      runs = runs.filter((r) => r.review_status === 'pending' || r.review_status === 'in_review');
    } else if (listState.reviewTab === 'reviewed') {
      runs = runs.filter((r) =>
        r.review_status === 'approved' ||
        r.review_status === 'changes_requested' ||
        r.review_status === 'skipped'
      );
    }

    // Type filter
    if (listState.typeFilter !== 'all') {
      runs = runs.filter((r) => r.run_type === listState.typeFilter);
    }

    // Outcome filter
    if (listState.outcomeFilter === 'passed') {
      runs = runs.filter((r) => r.outcome === 'all_passed');
    } else if (listState.outcomeFilter === 'failed') {
      runs = runs.filter((r) => r.outcome === 'all_failed');
    } else if (listState.outcomeFilter === 'mixed') {
      runs = runs.filter((r) => r.outcome === 'partial_failure');
    }

    // Search
    if (listState.searchText) {
      const q = listState.searchText.toLowerCase();
      runs = runs.filter((r) =>
        r.project_path.toLowerCase().includes(q) ||
        r.run_type.toLowerCase().includes(q) ||
        r.id.toLowerCase().includes(q)
      );
    }

    // Sort (data already sorted by server, re-sort client-side for other fields)
    if (listState.sortBy !== 'started_at') {
      const key = listState.sortBy;
      const dir = listState.sortOrder === 'asc' ? 1 : -1;
      runs = [...runs].sort((a, b) => {
        const av = a[key] || 0;
        const bv = b[key] || 0;
        return av < bv ? -dir : av > bv ? dir : 0;
      });
    }

    listState.filtered = runs;
    return runs;
  }

  function renderRunList() {
    const runs = applyFilters();
    const container = el('div', { className: 'flex flex-col gap-8' });

    // Review status tabs
    const reviewTabs = el('div', { className: 'tab-bar', style: 'background:transparent;border:none;padding:0;margin-bottom:12px' });
    const tabItems = [
      { key: 'all', label: 'All' },
      { key: 'needs_review', label: 'Needs Review' },
      { key: 'reviewed', label: 'Reviewed' },
    ];
    tabItems.forEach((t) => {
      const count = t.key === 'all'
        ? listState.allRuns.length
        : t.key === 'needs_review'
        ? listState.allRuns.filter((r) => r.review_status === 'pending' || r.review_status === 'in_review').length
        : listState.allRuns.filter((r) => r.review_status !== 'pending' && r.review_status !== 'in_review').length;
      const tabEl = el('div', {
        className: 'tab' + (listState.reviewTab === t.key ? ' active' : ''),
        onclick: () => { listState.reviewTab = t.key; renderRunList(); },
      }, `${t.label} (${count})`);
      reviewTabs.appendChild(tabEl);
    });
    container.appendChild(reviewTabs);

    // Filter bar: type, outcome, sort, search
    const filterBar = el('div', { className: 'filter-bar' });

    // Type filter chips
    const types = [
      { key: 'all', label: 'All types' },
      { key: 'interactive', label: 'Interactive' },
      { key: 'ralph_loop', label: 'Ralph' },
      { key: 'agent_team', label: 'Team' },
    ];
    types.forEach((t) => {
      filterBar.appendChild(el('div', {
        className: 'filter-chip' + (listState.typeFilter === t.key ? ' active' : ''),
        onclick: () => { listState.typeFilter = t.key; renderRunList(); },
      }, t.label));
    });

    // Outcome filter chips
    filterBar.appendChild(el('span', { style: 'width:1px;height:16px;background:var(--border);margin:0 4px' }));
    const outcomes = [
      { key: 'all', label: 'Any outcome' },
      { key: 'passed', label: 'Passed' },
      { key: 'failed', label: 'Failed' },
      { key: 'mixed', label: 'Mixed' },
    ];
    outcomes.forEach((o) => {
      filterBar.appendChild(el('div', {
        className: 'filter-chip' + (listState.outcomeFilter === o.key ? ' active' : ''),
        onclick: () => { listState.outcomeFilter = o.key; renderRunList(); },
      }, o.label));
    });

    // Sort selector
    filterBar.appendChild(el('span', { style: 'flex:1' }));
    const sortSelect = el('select', {
      className: 'filter-search',
      style: 'width:auto;cursor:pointer',
    });
    const sortOptions = [
      { value: 'started_at', label: 'Most recent' },
      { value: 'total_files_changed', label: 'Most files' },
      { value: 'session_count', label: 'Most sessions' },
      { value: 'duration_seconds', label: 'Longest' },
    ];
    sortOptions.forEach((opt) => {
      const o = el('option', { value: opt.value }, opt.label);
      if (listState.sortBy === opt.value) o.selected = true;
      sortSelect.appendChild(o);
    });
    sortSelect.onchange = () => {
      listState.sortBy = sortSelect.value;
      listState.sortOrder = 'desc';
      renderRunList();
    };
    filterBar.appendChild(sortSelect);

    // Search input
    const searchInput = el('input', {
      className: 'filter-search',
      type: 'text',
      placeholder: 'Search… (/)',
      value: listState.searchText,
    });
    searchInput.oninput = () => {
      listState.searchText = searchInput.value;
      renderRunList();
      // Restore focus after re-render
      const newInput = $('.filter-search[type="text"]');
      if (newInput) {
        newInput.focus();
        newInput.selectionStart = newInput.selectionEnd = newInput.value.length;
      }
    };
    filterBar.appendChild(searchInput);

    container.appendChild(filterBar);

    // Run count
    container.appendChild(
      el('div', { className: 'text-muted mb-8', style: 'font-size:12px' },
        `${runs.length} run${runs.length !== 1 ? 's' : ''}`)
    );

    // Run cards
    if (!runs.length) {
      container.appendChild(
        el('div', { className: 'empty-state' },
          el('p', null, 'No runs match the current filters.'))
      );
    } else {
      runs.forEach((run) => {
        const card = el(
          'div',
          {
            className: 'card run-card',
            onclick: () => navigate(`#/runs/${run.id}`),
            style: 'cursor:pointer',
          },
          el('div', { className: 'flex items-center justify-between mb-8' },
            el('div', { className: 'flex items-center gap-8' },
              el('span', { className: 'text-muted' }, runTypeIcon(run.run_type)),
              el('strong', null, runTypeLabel(run.run_type)),
              outcomeBadge(run.outcome, run.sessions_passed, run.sessions_failed)
            ),
            el('div', { className: 'flex items-center gap-8' },
              reviewBadge(run.review_status),
              el('span', { className: 'text-muted', style: 'font-size:12px' },
                timeAgo(run.started_at))
            )
          ),
          el('div', { className: 'flex gap-16 text-secondary', style: 'font-size:12px' },
            el('span', null,
              `${run.session_count} session${run.session_count !== 1 ? 's' : ''}`),
            el('span', null, `${run.total_files_changed} files`),
            el('span', null, formatDuration(run.duration_seconds)),
            run.unexplained_count > 0
              ? el('span', { className: 'text-amber' },
                  `${run.unexplained_count} unexplained`)
              : null
          ),
          el('div', { className: 'text-muted truncate', style: 'font-size:11px;margin-top:4px' },
            run.project_path)
        );
        container.appendChild(card);
      });
    }

    setMain(container);
    setupListNav(runs, (run) => navigate(`#/runs/${run.id}`));
  }

  route('/', async () => {
    state.currentPage = 'list';
    hideFooter();
    setBreadcrumb([{ text: 'Runs' }]);
    setTabBar([], 0, () => {});
    showLoading();

    try {
      const runs = await api.get('/runs?sort_by=started_at&sort_order=desc');
      listState.allRuns = runs;
      listState.filtered = runs;

      if (!runs.length) {
        setMain(
          el('div', { className: 'empty-state' },
            el('h2', null, 'No runs found'),
            el('p', null, 'Run `chronicle ingest` to import Claude Code sessions.')
          )
        );
        return;
      }

      renderRunList();
    } catch (e) {
      showError(e.message);
    }
  });

  // ── Run Detail Page (Tasks 2.5–2.9) ─────────────
  const runDetail = {
    run: null,
    sessions: [],
    hotFiles: [],
    failing: [],
    dirTree: [],
    commits: [],
  };

  route('/runs/:id', async (params) => {
    state.currentPage = 'run';
    showLoading();

    try {
      // Fetch run and supporting data in parallel
      const [run, sessions, hotFiles, failing, dirTree, commits] = await Promise.all([
        api.get(`/runs/${params.id}`),
        api.get(`/runs/${params.id}/sessions`),
        api.get(`/runs/${params.id}/hot-files`),
        api.get(`/runs/${params.id}/failing`),
        api.get(`/runs/${params.id}/directory-tree`),
        api.get(`/runs/${params.id}/commits`),
      ]);

      runDetail.run = run;
      runDetail.sessions = sessions;
      runDetail.hotFiles = hotFiles;
      runDetail.failing = failing;
      runDetail.dirTree = dirTree;
      runDetail.commits = commits;

      setBreadcrumb([
        { text: 'Runs', href: '#/' },
        { text: `${runTypeLabel(run.run_type)} — ${run.id.slice(0, 8)}` },
      ]);

      const tabs = [
        { label: 'Overview' },
        { label: 'Timeline' },
        { label: 'Changes' },
        { label: 'Conversation' },
        { label: 'Diff' },
      ];

      function renderTab(index) {
        setTabBar(tabs, index, renderTab);
        const content = el('div', { className: 'mt-16' });

        switch (index) {
          case 0:
            content.appendChild(renderRunOverview(run, sessions, hotFiles, failing, commits, renderTab));
            break;
          case 1:
            content.appendChild(renderTimeline(run, sessions, commits));
            break;
          case 2:
            content.appendChild(renderChanges(run, dirTree));
            break;
          case 3:
            content.appendChild(renderConversation(run, sessions));
            break;
          case 4:
            content.appendChild(renderDiffTab(run, params.id));
            break;
        }

        setMain(content);
      }

      renderTab(0);
      showFooter(params.id, run.review?.status || 'pending');
      setupDetailNav(renderTab);
    } catch (e) {
      showError(e.message);
    }
  });

  // ── Overview Tab (Task 2.5) ─────────────────────
  function renderRunOverview(run, sessions, hotFiles, failing, commits, onSwitchTab) {
    const frag = el('div', { className: 'flex flex-col gap-16' });
    const stats = run.stats || {};
    const outcomeType = formatOutcomeType(run.outcome);
    const passed = stats.sessions_passed || 0;
    const failed = stats.sessions_failed || 0;
    const incomplete = stats.sessions_incomplete || 0;
    const total = passed + failed + incomplete;

    // Outcome bar — visual pass/fail proportions
    const outcomeCard = el('div', { className: 'card' });
    outcomeCard.appendChild(
      el('div', { className: 'flex items-center justify-between mb-8' },
        el('strong', null, 'Outcome'),
        outcomeBadge(outcomeType, passed, failed)
      )
    );

    let activeFilter = null;
    let sessCard = null;
    let filterChip = null;

    function applySessionFilter(type) {
      if (activeFilter === type) {
        activeFilter = null;
      } else {
        activeFilter = type;
      }
      if (sessCard) {
        const rows = sessCard.querySelectorAll('[data-outcome-type]');
        rows.forEach((row) => {
          row.style.display = (!activeFilter || row.dataset.outcomeType === activeFilter) ? '' : 'none';
        });
      }
      if (filterChip) {
        if (activeFilter) {
          filterChip.textContent = `Showing: ${activeFilter} ✕`;
          filterChip.style.display = '';
        } else {
          filterChip.style.display = 'none';
        }
      }
    }

    if (total > 0) {
      const bar = el('div', { style: 'display:flex;height:8px;border-radius:4px;overflow:hidden;background:var(--bg-code);margin-bottom:8px' });
      if (passed > 0) {
        bar.appendChild(el('div', { style: `width:${(passed / total) * 100}%;background:var(--heat-created);cursor:pointer`, onclick: () => applySessionFilter('passed') }));
      }
      if (failed > 0) {
        bar.appendChild(el('div', { style: `width:${(failed / total) * 100}%;background:var(--heat-deleted);cursor:pointer`, onclick: () => applySessionFilter('failed') }));
      }
      if (incomplete > 0) {
        bar.appendChild(el('div', { style: `width:${(incomplete / total) * 100}%;background:var(--heat-modified);cursor:pointer`, onclick: () => applySessionFilter('incomplete') }));
      }
      outcomeCard.appendChild(bar);

      const legend = el('div', { className: 'flex gap-12', style: 'font-size:12px' });
      if (passed > 0) legend.appendChild(el('span', { className: 'text-green' }, `${passed} passed`));
      if (failed > 0) legend.appendChild(el('span', { className: 'text-red' }, `${failed} failed`));
      if (incomplete > 0) legend.appendChild(el('span', { className: 'text-amber' }, `${incomplete} incomplete`));
      outcomeCard.appendChild(legend);
    }

    // Aggregate stats
    outcomeCard.appendChild(
      el('div', { className: 'flex gap-16 text-secondary mt-8', style: 'font-size:12px' },
        el('span', null, `${run.session_ids?.length || 0} sessions`),
        el('span', null, `${stats.total_files_changed || 0} files`),
        el('span', null, `+${stats.total_lines_added || 0} -${stats.total_lines_removed || 0}`),
        el('span', null, formatDuration(run.duration_seconds || 0)),
        stats.total_tokens_in
          ? el('span', null,
              `${Math.round((stats.total_tokens_in || 0) / 1000)}k / ${Math.round((stats.total_tokens_out || 0) / 1000)}k tokens`)
          : null
      )
    );
    frag.appendChild(outcomeCard);

    // jj activity sparkline
    if (commits && commits.length > 0) {
      const sparkCard = el('div', { className: 'card' },
        el('div', { className: 'flex items-center gap-8 mb-8' },
          el('strong', null, 'jj Activity'),
          el('span', { className: 'badge badge-muted' }, `${commits.length} commits`)
        )
      );
      const sparkline = el('div', { className: 'sparkline' });
      const maxTotal = Math.max(...commits.map(c => (c.lines_added || 0) + (c.lines_removed || 0)), 1);
      commits.forEach(c => {
        const total = (c.lines_added || 0) + (c.lines_removed || 0);
        const height = Math.max(2, Math.round((total / maxTotal) * 28));
        const desc = c.description || '';
        let color = 'var(--heat-modified)';
        if (desc.startsWith('impl:')) color = 'var(--heat-created)';
        else if (desc.startsWith('test:')) color = 'var(--green)';
        else if (desc.startsWith('fix:')) color = 'var(--heat-deleted)';
        else if (desc.startsWith('read:')) color = 'var(--accent)';
        const bar = el('div', {
          className: 'sparkline-bar',
          style: `height:${height}px;background:${color}`,
          title: `${desc} (+${c.lines_added || 0} -${c.lines_removed || 0})`,
        });
        sparkline.appendChild(bar);
      });
      sparkCard.appendChild(sparkline);
      frag.appendChild(sparkCard);
    }

    // Unexplained changes banner
    if (run.unexplained_files?.length) {
      const banner = el('div', { className: 'banner banner-warn' },
        el('strong', null,
          `${run.unexplained_files.length} unexplained file${run.unexplained_files.length > 1 ? 's' : ''} — changes not discussed in conversation`),
        el('div', { className: 'mt-8', style: 'font-size:12px' },
          run.unexplained_files.map((f) =>
            el('div', {
              className: 'mono',
              style: 'cursor:pointer;text-decoration:underline',
              onclick: (e) => {
                e.preventDefault();
                if (onSwitchTab) {
                  onSwitchTab(4);
                  setTimeout(() => {
                    const target = document.querySelector(`[data-path="${CSS.escape(f)}"]`);
                    if (target) target.scrollIntoView({ behavior: 'smooth', block: 'start' });
                  }, 500);
                }
              },
            }, f)
          )
        )
      );
      frag.appendChild(banner);
    }

    // Hot files (touched by 3+ sessions)
    if (hotFiles.length > 0) {
      const hotCard = el('div', { className: 'card' },
        el('div', { className: 'flex items-center gap-8 mb-8' },
          el('strong', null, 'Hot Files'),
          el('span', { className: 'badge badge-warn' }, `${hotFiles.length} files touched 3+ times`)
        )
      );
      const table = el('div', { style: 'font-size:12px' });
      hotFiles.forEach((f) => {
        table.appendChild(
          el('div', { className: 'flex items-center justify-between', style: 'padding:4px 0;border-bottom:var(--border-width) solid var(--border)' },
            el('span', { className: 'mono truncate', style: 'flex:1' }, f.path),
            el('span', { className: 'text-amber', style: 'margin-left:12px;white-space:nowrap' },
              `${f.touch_count}× · +${f.lines_added} -${f.lines_removed}`)
          )
        );
      });
      hotCard.appendChild(table);
      frag.appendChild(hotCard);
    }

    // Failing iterations
    if (failing.length > 0) {
      const failCard = el('div', { className: 'card' },
        el('div', { className: 'flex items-center gap-8 mb-8' },
          el('strong', null, 'Failing Iterations'),
          el('span', { className: 'badge badge-error' }, `${failing.length} failed`)
        )
      );
      failing.forEach((s) => {
        const row = el('div', {
          className: 'flex items-center justify-between',
          style: 'padding:6px 0;border-bottom:var(--border-width) solid var(--border);cursor:pointer',
          onclick: () => navigate(`#/sessions/${s.id}`),
        },
          el('div', { className: 'flex items-center gap-8' },
            s.ralph_iteration_index != null
              ? el('span', { className: 'text-muted mono' }, `#${s.ralph_iteration_index}`)
              : null,
            el('span', { className: 'mono', style: 'font-size:12px' }, s.id.slice(0, 8)),
            el('span', { className: 'badge badge-error' }, s.outcome)
          ),
          el('div', { className: 'text-secondary', style: 'font-size:12px' },
            `${s.files_changed_count} files · ${formatDuration(s.duration_seconds)}`)
        );
        failCard.appendChild(row);
      });
      frag.appendChild(failCard);
    }

    // Session list summary
    if (sessions.length > 1) {
      sessCard = el('div', { className: 'card' },
        el('div', { className: 'flex items-center gap-8 mb-8' },
          el('strong', null, 'Sessions'),
          el('span', { className: 'text-muted', style: 'font-size:12px' }, `${sessions.length} total`)
        )
      );
      filterChip = el('div', {
        className: 'filter-chip active',
        style: 'display:none;cursor:pointer;margin-bottom:8px',
        onclick: () => applySessionFilter(activeFilter),
      });
      sessCard.appendChild(filterChip);
      sessions.forEach((s) => {
        const outclass = s.outcome === 'success' || s.outcome === 'unknown' ? 'badge-ok'
          : (s.outcome === 'test_failure' || s.outcome === 'build_failure') ? 'badge-error'
          : 'badge-muted';
        const outcomeCategory = (s.outcome === 'success' || s.outcome === 'unknown') ? 'passed'
          : (s.outcome === 'test_failure' || s.outcome === 'build_failure') ? 'failed'
          : 'incomplete';
        const row = el('div', {
          style: 'display:flex;align-items:center;justify-content:space-between;padding:4px 0;border-bottom:var(--border-width) solid var(--border);font-size:12px;cursor:pointer',
          onclick: () => navigate(`#/sessions/${s.id}`),
        },
          el('div', { className: 'flex items-center gap-8' },
            s.ralph_iteration_index != null
              ? el('span', { className: 'text-muted mono' }, `#${s.ralph_iteration_index}`)
              : null,
            el('span', { className: 'mono' }, s.id.slice(0, 8)),
            el('span', { className: `badge ${outclass}` }, s.outcome),
            s.team_role ? el('span', { className: 'badge badge-info' }, s.team_role) : null
          ),
          el('div', { className: 'text-muted' },
            `${s.files_changed_count} files · ${formatDuration(s.duration_seconds)}`)
        );
        row.dataset.outcomeType = outcomeCategory;
        sessCard.appendChild(row);
      });
      frag.appendChild(sessCard);
    }

    // Ralph prompt if present
    if (run.ralph_prompt) {
      const promptCard = el('div', { className: 'card' },
        el('strong', { className: 'mb-8', style: 'display:block' }, 'Ralph Prompt'),
        el('pre', { style: 'font-size:12px;white-space:pre-wrap;color:var(--text-secondary);margin:0' },
          run.ralph_prompt)
      );
      frag.appendChild(promptCard);
    }

    return frag;
  }

  function formatOutcomeType(outcome) {
    if (!outcome) return 'unknown';
    if (typeof outcome === 'string') return outcome;
    if (outcome.AllPassed !== undefined) return 'all_passed';
    if (outcome.AllFailed !== undefined) return 'all_failed';
    if (outcome.PartialFailure !== undefined) return 'partial_failure';
    return 'unknown';
  }

  // ── Timeline Tab (Task 2.6) ─────────────────────
  function renderTimeline(run, sessions, commits) {
    const frag = el('div', { className: 'flex flex-col gap-8' });

    if (!sessions.length) {
      return el('div', { className: 'empty-state' }, el('p', null, 'No sessions in this run.'));
    }

    // Build session→commits mapping by timestamp range
    const sessionCommitsMap = new Map();
    const commitsArr = commits || [];
    sessions.forEach((s) => {
      const matched = commitsArr.filter((c) =>
        c.timestamp >= s.started_at && c.timestamp <= s.ended_at
      );
      sessionCommitsMap.set(s.id, matched);
    });

    // Group passing sessions for compression
    let i = 0;
    while (i < sessions.length) {
      const s = sessions[i];
      const isPassing = s.outcome === 'success' || s.outcome === 'unknown';

      if (isPassing) {
        // Collect consecutive passing sessions
        let j = i;
        while (j < sessions.length && (sessions[j].outcome === 'success' || sessions[j].outcome === 'unknown')) {
          j++;
        }
        const group = sessions.slice(i, j);

        if (group.length > 3) {
          // Compress into a single summary card
          const totalFiles = group.reduce((n, s2) => n + s2.files_changed_count, 0);
          const summary = el('div', { className: 'card', style: 'opacity:0.7;cursor:pointer' },
            el('div', { className: 'flex items-center justify-between' },
              el('div', { className: 'flex items-center gap-8' },
                el('span', { className: 'text-green' }, '✓'),
                el('strong', { style: 'font-size:13px' },
                  `Iterations ${idxLabel(group[0])}–${idxLabel(group[group.length - 1])}: all passed`),
              ),
              el('span', { className: 'text-muted', style: 'font-size:12px' },
                `${group.length} sessions · ${totalFiles} files`)
            )
          );
          // Click to expand
          let expanded = false;
          summary.onclick = () => {
            if (expanded) {
              // Collapse: remove inserted cards
              while (summary.nextElementSibling && summary.nextElementSibling.dataset.grouped === 'true') {
                summary.nextElementSibling.remove();
              }
              expanded = false;
              summary.style.opacity = '0.7';
            } else {
              // Expand: insert individual cards after summary
              const fragment = document.createDocumentFragment();
              group.forEach((gs) => {
                const card = renderSessionTimelineCard(gs, sessionCommitsMap.get(gs.id) || []);
                card.dataset.grouped = 'true';
                fragment.appendChild(card);
              });
              summary.after(fragment);
              expanded = true;
              summary.style.opacity = '0.4';
            }
          };
          frag.appendChild(summary);
        } else {
          group.forEach((gs) => frag.appendChild(renderSessionTimelineCard(gs, sessionCommitsMap.get(gs.id) || [])));
        }
        i = j;
      } else {
        // Failing session — always shown
        frag.appendChild(renderSessionTimelineCard(s, sessionCommitsMap.get(s.id) || []));
        i++;
      }
    }

    return frag;
  }

  function idxLabel(session) {
    return session.ralph_iteration_index != null ? `#${session.ralph_iteration_index}` : session.id.slice(0, 8);
  }

  function renderSessionTimelineCard(s, sessionCommits) {
    sessionCommits = sessionCommits || [];
    const isFailing = s.outcome === 'test_failure' || s.outcome === 'build_failure';
    const borderStyle = isFailing ? 'border-left:3px solid var(--red)' : '';

    const linesAdded = sessionCommits.reduce((n, c) => n + (c.lines_added || 0), 0);
    const linesRemoved = sessionCommits.reduce((n, c) => n + (c.lines_removed || 0), 0);

    const card = el('div', {
      className: 'card',
      style: `cursor:pointer;${borderStyle}`,
    },
      el('div', { className: 'flex items-center justify-between mb-8' },
        el('div', { className: 'flex items-center gap-8' },
          s.ralph_iteration_index != null
            ? el('span', { className: 'text-muted mono', style: 'font-size:12px' }, `#${s.ralph_iteration_index}`)
            : null,
          el('span', { className: 'mono', style: 'font-size:12px' }, s.id.slice(0, 8)),
          el('span', { className: `badge ${isFailing ? 'badge-error' : 'badge-ok'}` }, s.outcome),
          s.team_role ? el('span', { className: 'badge badge-info' }, s.team_role) : null
        ),
        el('span', { className: 'text-muted', style: 'font-size:12px' },
          timeAgo(s.started_at))
      ),
      el('div', { className: 'flex gap-12 text-secondary', style: 'font-size:12px' },
        el('span', null, `${s.files_changed_count} files`),
        el('span', null, `${s.message_count} msgs`),
        el('span', null, formatDuration(s.duration_seconds)),
        el('span', { className: 'text-green' }, `+${linesAdded}`),
        el('span', { className: 'text-red' }, `-${linesRemoved}`)
      )
    );

    if (sessionCommits.length > 0) {
      card.appendChild(
        el('div', { style: 'margin-top:6px;font-size:11px;color:var(--text-muted)' },
          ...sessionCommits.map((c) =>
            el('div', { className: 'mono truncate', style: 'padding:1px 0' },
              `${c.change_id.slice(0, 4)} ${c.description || '(no description)'}`)
          )
        )
      );
    }

    // Expand/collapse on click
    let expanded = false;
    let expandDiv = null;
    card.onclick = async (e) => {
      if (expandDiv && expandDiv.contains(e.target)) return;
      if (expanded) {
        if (expandDiv) expandDiv.remove();
        expandDiv = null;
        expanded = false;
        return;
      }

      try {
        const session = await api.get(`/sessions/${s.id}`);
        expandDiv = el('div', {
          style: 'margin-top:10px;padding-top:10px;border-top:var(--border-width) solid var(--border)',
          onclick: (ev) => ev.stopPropagation(),
        });

        // Conversation snippet
        const conv = session.conversation || [];
        const firstHuman = conv.find((m) => m.role === 'human');
        const firstAssistant = conv.find((m) => m.role === 'assistant');

        function extractText(msg) {
          if (!msg) return '';
          if (typeof msg.content === 'string') return msg.content;
          if (Array.isArray(msg.content)) {
            return msg.content
              .filter((b) => typeof b === 'string' || b.type === 'text')
              .map((b) => typeof b === 'string' ? b : b.text || '')
              .join(' ');
          }
          return '';
        }

        function truncate(text, max) {
          if (text.length <= max) return text;
          return text.slice(0, max) + '\u2026';
        }

        if (firstHuman || firstAssistant) {
          const convDiv = el('div', { style: 'margin-bottom:8px;font-size:12px' });
          if (firstHuman) {
            convDiv.appendChild(el('div', { style: 'margin-bottom:4px' },
              el('strong', { style: 'color:var(--text-secondary)' }, 'Human: '),
              el('span', { className: 'text-muted' }, truncate(extractText(firstHuman), 200))
            ));
          }
          if (firstAssistant) {
            convDiv.appendChild(el('div', null,
              el('strong', { style: 'color:var(--text-secondary)' }, 'Assistant: '),
              el('span', { className: 'text-muted' }, truncate(extractText(firstAssistant), 200))
            ));
          }
          expandDiv.appendChild(convDiv);
        }

        // Diff summary from commits
        if (sessionCommits.length > 0) {
          const diffDiv = el('div', { style: 'font-size:11px;margin-bottom:8px' });
          sessionCommits.forEach((c) => {
            (c.files || []).forEach((f) => {
              diffDiv.appendChild(el('div', { className: 'mono text-muted', style: 'padding:1px 0' }, f));
            });
          });
          expandDiv.appendChild(diffDiv);
        }

        // "Open ->" link
        expandDiv.appendChild(el('a', {
          href: `#/sessions/${s.id}`,
          style: 'font-size:12px;color:var(--accent)',
          onclick: (ev) => { ev.stopPropagation(); },
        }, 'Open \u2192'));

        card.appendChild(expandDiv);
        expanded = true;
      } catch (err) {
        // Silently fail - card still works
      }
    };

    return card;
  }

  // ── Changes Tab (Task 2.7) ──────────────────────
  function renderChanges(run, dirTree) {
    const frag = el('div', { className: 'flex flex-col gap-12' });
    const files = run.files_changed || [];

    if (!files.length && !dirTree.length) {
      return el('div', { className: 'empty-state' }, el('p', null, 'No files changed in this run.'));
    }

    // Unexplained banner
    const unexplained = files.filter((f) => f.discussed_in_conversation === false);
    if (unexplained.length > 0) {
      frag.appendChild(
        el('div', { className: 'banner banner-warn' },
          el('strong', null, `${unexplained.length} unexplained file${unexplained.length > 1 ? 's' : ''}`))
      );
    }

    // Filter chips with counts
    const created = files.filter((f) => f.change_type === 'created' || f.change_type === 'Created').length;
    const modified = files.filter((f) => f.change_type === 'modified' || f.change_type === 'Modified').length;
    const deleted = files.filter((f) => f.change_type === 'deleted' || f.change_type === 'Deleted').length;
    const hot = files.filter((f) => f.touch_count >= 3).length;

    const chips = el('div', { className: 'filter-bar' });
    chips.appendChild(el('div', { className: 'filter-chip active' }, `All ${files.length}`));
    if (created) chips.appendChild(el('div', { className: 'filter-chip' }, `Created ${created}`));
    if (modified) chips.appendChild(el('div', { className: 'filter-chip' }, `Modified ${modified}`));
    if (deleted) chips.appendChild(el('div', { className: 'filter-chip' }, `Deleted ${deleted}`));
    if (unexplained.length) chips.appendChild(el('div', { className: 'filter-chip', style: 'color:var(--amber)' }, `Unexplained ${unexplained.length}`));
    if (hot) chips.appendChild(el('div', { className: 'filter-chip' }, `Hot ${hot}`));
    frag.appendChild(chips);

    // Directory card grid
    dirTree.forEach((dir) => {
      const card = el('div', { className: 'card' });

      // Directory header with heatbar
      const createdCount = dir.files.filter((f) => f.change_type === 'created').length;
      const modifiedCount = dir.files.filter((f) => f.change_type === 'modified').length;
      const deletedCount = dir.files.filter((f) => f.change_type === 'deleted').length;
      const totalCount = dir.files.length;

      card.appendChild(
        el('div', { className: 'flex items-center justify-between mb-8' },
          el('div', { className: 'flex items-center gap-8' },
            el('strong', { style: 'font-size:13px' }, dir.directory || '.'),
            el('span', { className: 'text-muted', style: 'font-size:12px' }, `${totalCount} files`)
          ),
          el('span', { className: 'text-secondary', style: 'font-size:12px' },
            `+${dir.total_lines_added} -${dir.total_lines_removed}`)
        )
      );

      // Heatbar
      if (totalCount > 0) {
        const heatbar = el('div', { className: 'heatbar', style: 'margin-bottom:8px' });
        if (createdCount) heatbar.appendChild(el('div', { className: 'heatbar-seg heatbar-created', style: `width:${(createdCount / totalCount) * 100}%` }));
        if (modifiedCount) heatbar.appendChild(el('div', { className: 'heatbar-seg heatbar-modified', style: `width:${(modifiedCount / totalCount) * 100}%` }));
        if (deletedCount) heatbar.appendChild(el('div', { className: 'heatbar-seg heatbar-deleted', style: `width:${(deletedCount / totalCount) * 100}%` }));
        card.appendChild(heatbar);
      }

      // File list
      dir.files.forEach((f) => {
        const isUnexplained = f.discussed === false;
        const fname = f.path.split('/').pop();
        const changeColor = f.change_type === 'created' ? 'text-green'
          : f.change_type === 'deleted' ? 'text-red' : 'text-secondary';
        card.appendChild(
          el('div', {
            className: 'flex items-center justify-between',
            style: `font-size:12px;padding:2px 0;${isUnexplained ? 'background:var(--amber-bg);margin:0 -4px;padding:2px 4px;border-radius:3px' : ''}`,
          },
            el('div', { className: 'flex items-center gap-4' },
              el('span', { className: `mono ${changeColor}` }, fname),
              f.touch_count > 1 ? el('span', { className: 'badge badge-muted', style: 'font-size:10px' }, `${f.touch_count}×`) : null,
              isUnexplained ? el('span', { className: 'text-amber', style: 'font-size:10px' }, '⚠') : null
            ),
            el('span', { className: 'text-muted' }, `+${f.lines_added} -${f.lines_removed}`)
          )
        );
      });

      frag.appendChild(card);
    });

    return frag;
  }

  // ── Conversation Tab (Task 2.8) ─────────────────
  function renderConversation(run, sessions) {
    const frag = el('div', { className: 'flex flex-col gap-8' });

    if (!sessions.length) {
      return el('div', { className: 'empty-state' }, el('p', null, 'No sessions.'));
    }

    // Session/iteration selector for multi-session runs
    let selectedIdx = sessions.length > 1
      ? sessions.findIndex((s) => s.outcome === 'test_failure' || s.outcome === 'build_failure')
      : 0;
    if (selectedIdx < 0) selectedIdx = sessions.length - 1;

    if (sessions.length > 1) {
      const selector = el('div', { className: 'filter-bar mb-16' });
      sessions.forEach((s, i) => {
        const isFailing = s.outcome === 'test_failure' || s.outcome === 'build_failure';
        const label = s.ralph_iteration_index != null ? `#${s.ralph_iteration_index}` : s.id.slice(0, 8);
        selector.appendChild(el('div', {
          className: `filter-chip${i === selectedIdx ? ' active' : ''}`,
          style: isFailing ? 'border-color:var(--red);color:var(--red)' : '',
          onclick: () => {
            selectedIdx = i;
            loadConversation(sessions[i].id, convContainer);
            // Update chip selection
            Array.from(selector.children).forEach((c, j) => c.classList.toggle('active', j === i));
          },
        }, label));
      });
      frag.appendChild(selector);
    }

    const convContainer = el('div');
    frag.appendChild(convContainer);
    loadConversation(sessions[selectedIdx].id, convContainer);

    return frag;
  }

  async function loadConversation(sessionId, container) {
    container.innerHTML = '';
    container.appendChild(el('div', { className: 'loading' }, el('div', { className: 'spinner' }), 'Loading conversation…'));

    try {
      const session = await api.get(`/sessions/${sessionId}`);
      container.innerHTML = '';

      const messages = session.conversation || [];
      if (!messages.length) {
        container.appendChild(el('div', { className: 'empty-state' }, el('p', null, 'No conversation messages.')));
        return;
      }

      // Detect internal/system messages (XML tags from hooks, commands, etc.)
      const internalPatterns = [
        /^<local-command-/,
        /^<command-name>/,
        /^<system-reminder>/,
        /^<task-notification>/,
        /<\/local-command-/,
        /<\/command-name>/,
        /<\/command-args>/,
        /<\/system-reminder>/,
        /<\/task-notification>/,
      ];
      function isInternalMessage(msg) {
        const text = (msg.text ?? '').trim();
        if (!text) return false;
        return internalPatterns.some(re => re.test(text));
      }

      // Group messages into prompt/response turns:
      // Each turn starts with a user message, followed by assistant/system messages until the next user message.
      const turns = [];
      let current = null;

      messages.forEach((msg) => {
        const role = (msg.role || '').toLowerCase();
        const isUser = role === 'human' || role === 'user';
        const text = msg.text ?? '';
        const toolCalls = msg.tool_calls || [];
        if (!text && !toolCalls.length) return;

        if (isUser) {
          current = { prompt: msg, responses: [], internal: isInternalMessage(msg) };
          turns.push(current);
        } else if (current) {
          current.responses.push(msg);
        } else {
          // Assistant message before any user message
          current = { prompt: null, responses: [msg], internal: false };
          turns.push(current);
        }
      });

      // Match jj commits to turns by timestamp
      const jjChanges = (session.jj_changes || []).slice().sort(
        (a, b) => new Date(a.timestamp) - new Date(b.timestamp)
      );

      // For each turn, find jj commits that happened between this prompt and the next prompt
      turns.forEach((turn, i) => {
        const turnStart = turn.prompt ? new Date(turn.prompt.timestamp) : null;
        const nextTurn = turns[i + 1];
        const turnEnd = nextTurn && nextTurn.prompt ? new Date(nextTurn.prompt.timestamp) : null;
        turn.commits = jjChanges.filter((c) => {
          const ct = new Date(c.timestamp);
          if (turnStart && ct < turnStart) return false;
          if (turnEnd && ct >= turnEnd) return false;
          return true;
        });
      });

      // Show hidden toggle (like macOS hidden files)
      let showHidden = false;
      const hiddenCount = turns.filter(t => t.internal).length;

      const toolbar = el('div', { style: 'display:flex;align-items:center;justify-content:space-between;margin-bottom:8px;padding:4px 0' });
      const visibleCount = turns.length - hiddenCount;
      const countLabel = el('span', { style: 'font-size:12px;color:var(--text-muted)' },
        `${visibleCount} prompts${hiddenCount ? ` (${hiddenCount} internal hidden)` : ''}`
      );
      toolbar.appendChild(countLabel);

      if (hiddenCount) {
        const toggleBtn = el('button', {
          className: 'btn btn-sm',
          style: 'font-size:11px;padding:2px 8px;opacity:0.7',
          onclick: () => {
            showHidden = !showHidden;
            toggleBtn.textContent = showHidden ? 'Hide internal' : 'Show internal';
            countLabel.textContent = showHidden
              ? `${turns.length} prompts (showing all)`
              : `${visibleCount} prompts (${hiddenCount} internal hidden)`;
            container.querySelectorAll('.conv-turn-internal').forEach(el => {
              el.style.display = showHidden ? '' : 'none';
            });
          },
        }, 'Show internal');
        toolbar.appendChild(toggleBtn);
      }
      container.appendChild(toolbar);

      turns.forEach((turn, turnIdx) => {
        const turnEl = el('div', {
          className: turn.internal ? 'conv-turn-internal' : '',
          style: `margin-bottom:8px${turn.internal ? ';display:none' : ''}`,
        });

        // Prompt bubble (always visible)
        if (turn.prompt) {
          const promptText = turn.prompt.text ?? '';
          const truncPrompt = promptText.length > 300 ? promptText.slice(0, 300) + '…' : promptText;
          const responseCount = turn.responses.length;
          const toolCount = turn.responses.reduce((n, m) => n + (m.tool_calls || []).length, 0);

          const summaryParts = [];
          if (responseCount) summaryParts.push(`${responseCount} messages`);
          if (toolCount) summaryParts.push(`${toolCount} tool calls`);
          const summaryText = summaryParts.length ? summaryParts.join(', ') : 'no response';

          const promptStyle = turn.internal
            ? 'background:var(--bg-code);color:var(--text-muted);padding:10px 14px;border-radius:var(--radius-sm);font-size:13px;cursor:pointer;user-select:none;opacity:0.6;border:1px dashed var(--border)'
            : 'background:var(--accent-bg);color:var(--accent-text);padding:10px 14px;border-radius:var(--radius-sm);font-size:13px;cursor:pointer;user-select:none';
          const promptBubble = el('div', {
            style: promptStyle,
            onclick: () => {
              const body = turnEl.querySelector('.conv-responses');
              if (body) {
                const open = body.style.display !== 'none';
                body.style.display = open ? 'none' : 'block';
                arrow.textContent = open ? '▶' : '▼';
              }
            },
          });

          const isTruncated = promptText.length > 300;

          const header = el('div', { style: 'display:flex;align-items:center;gap:6px' });
          const arrow = el('span', { style: 'font-size:10px;color:var(--accent-text);opacity:0.6;flex-shrink:0' }, '▶');
          header.appendChild(arrow);
          header.appendChild(el('span', { style: 'font-size:11px;color:var(--accent-text);opacity:0.5;flex-shrink:0' }, `#${turnIdx + 1}`));
          header.appendChild(el('div', { style: 'white-space:pre-wrap;word-break:break-word;flex:1' }, truncPrompt));
          promptBubble.appendChild(header);

          const footer = el('div', {
            style: 'font-size:11px;color:var(--accent-text);opacity:0.5;margin-top:4px;padding-left:16px;display:flex;align-items:center;gap:8px',
          });
          footer.appendChild(el('span', null, summaryText));
          if (isTruncated) {
            footer.appendChild(el('span', null, `· ${promptText.length} chars`));
            const expandLink = el('span', {
              style: 'text-decoration:underline;cursor:pointer;opacity:1;color:var(--accent-text)',
              onclick: (e) => { e.stopPropagation(); showPromptModal(`Prompt #${turnIdx + 1}`, promptText); },
            }, 'view full prompt');
            footer.appendChild(expandLink);
          }
          promptBubble.appendChild(footer);

          // Show jj commits attributed to this turn
          if (turn.commits && turn.commits.length) {
            const commitsRow = el('div', {
              style: 'margin-top:6px;padding-left:16px;display:flex;flex-wrap:wrap;gap:4px',
            });
            turn.commits.forEach((c) => {
              const badge = el('span', {
                style: 'font-size:10px;padding:2px 6px;border-radius:3px;background:rgba(255,255,255,0.15);display:inline-flex;align-items:center;gap:4px',
                title: `${c.change_id.slice(0, 8)} — ${c.files.length} files, +${c.lines_added} -${c.lines_removed}`,
              });
              badge.appendChild(el('span', { style: 'opacity:0.6' }, c.change_id.slice(0, 8)));
              badge.appendChild(el('span', null, c.description || '(no description)'));
              commitsRow.appendChild(badge);
            });
            promptBubble.appendChild(commitsRow);
          }

          turnEl.appendChild(promptBubble);
        }

        // Response container (collapsed by default)
        if (turn.responses.length) {
          const responsesEl = el('div', {
            className: 'conv-responses',
            style: `display:none;margin-left:12px;border-left:2px solid var(--border);padding-left:12px;margin-top:4px`,
          });

          turn.responses.forEach((msg) => {
            const role = (msg.role || '').toLowerCase();
            const isSystem = role === 'system';
            const bubble = el('div', {
              style: `padding:6px 10px;border-radius:var(--radius-sm);margin:3px 0;font-size:13px;${
                isSystem
                  ? 'background:var(--bg-code);color:var(--text-muted);font-style:italic'
                  : 'background:var(--bg-card);border:var(--border-width) solid var(--border)'
              }`,
            });

            const content = msg.text ?? '';
            const text = typeof content === 'string' ? content : JSON.stringify(content);
            const truncated = text.length > 500 ? text.slice(0, 500) + '…' : text;
            if (truncated) {
              bubble.appendChild(el('div', { style: 'white-space:pre-wrap;word-break:break-word' }, truncated));
            }

            const toolCalls = msg.tool_calls || [];
            toolCalls.forEach((tc) => {
              bubble.appendChild(
                el('div', {
                  className: 'mono',
                  style: 'font-size:11px;color:var(--text-muted);margin-top:4px;padding:4px;background:var(--bg-code);border-radius:3px',
                }, `⚡ ${tc.tool_name || tc.name || 'tool'}${tc.path ? `: ${tc.path}` : ''}`)
              );
            });

            responsesEl.appendChild(bubble);
          });

          turnEl.appendChild(responsesEl);
        }

        container.appendChild(turnEl);
      });
    } catch (e) {
      container.innerHTML = '';
      container.appendChild(el('div', { className: 'empty-state' }, el('p', null, `Could not load conversation for session ${sessionId.slice(0, 8)}.`)));
    }
  }

  // ── Diff Tab (Task 2.9) ─────────────────────────
  function renderDiffTab(run, runId) {
    const diffContent = el('div', { style: 'flex:1;min-width:0' });

    const files = run.files_changed || [];
    if (!files.length) {
      return el('div', { className: 'empty-state' }, el('p', null, 'No diff available.'));
    }

    // Load diff content (now grouped by commit)
    diffContent.appendChild(el('div', { className: 'loading' }, el('div', { className: 'spinner' }), 'Loading diff…'));
    loadDiff(runId, diffContent);

    return diffContent;
  }

  function renderDiffHunks(hunks, parent) {
    hunks.forEach((h) => {
      const block = el('div', { style: 'margin-bottom:16px' });
      block.dataset.path = h.path;
      block.appendChild(
        el('div', { className: 'mono', style: 'font-size:12px;font-weight:600;padding:4px 0;color:var(--text-primary)' },
          h.path)
      );
      const pre = el('div', { className: 'diff-block' });
      h.diff.split('\n').forEach((line) => {
        const lineEl = document.createElement('div');
        if (line.startsWith('+')) lineEl.className = 'diff-add';
        else if (line.startsWith('-')) lineEl.className = 'diff-rm';
        else if (line.startsWith('@@') || line.startsWith('diff ')) lineEl.className = 'diff-hdr';
        lineEl.textContent = line;
        pre.appendChild(lineEl);
      });
      block.appendChild(pre);
      parent.appendChild(block);
    });
  }

  async function loadDiff(runId, container) {
    try {
      const commits = await api.get(`/runs/${runId}/commits`);
      container.innerHTML = '';

      if (!commits.length) {
        container.appendChild(el('div', { className: 'empty-state' }, el('p', null, 'No diff data available (jj not accessible).')));
        return;
      }

      commits.forEach((commit) => {
        const section = el('div', { style: 'margin-bottom:4px' });

        // Commit header (clickable to toggle diffs)
        const header = el('div', {
          style: 'background:var(--bg-code);padding:10px 14px;border-radius:var(--radius-sm);border-left:3px solid var(--accent);cursor:pointer;user-select:none',
        });
        const titleRow = el('div', { style: 'display:flex;align-items:center;gap:8px' });
        const chevron = el('span', { style: 'font-size:11px;color:var(--text-muted);display:inline-block;transition:transform 0.15s;width:12px' }, '▶');
        titleRow.appendChild(chevron);
        titleRow.appendChild(el('span', { className: 'mono', style: 'font-size:11px;color:var(--text-muted)' }, commit.change_id.slice(0, 8)));
        titleRow.appendChild(el('strong', { style: 'font-size:13px' }, commit.description || '(no description)'));
        header.appendChild(titleRow);

        const metaRow = el('div', { style: 'font-size:11px;color:var(--text-muted);margin-top:4px;display:flex;gap:12px;padding-left:20px' });
        metaRow.appendChild(el('span', null, timeAgo(commit.timestamp)));
        metaRow.appendChild(el('span', null, `${commit.files.length} files`));
        metaRow.appendChild(el('span', { className: 'diff-add', style: 'background:none;font-size:11px' }, `+${commit.lines_added}`));
        metaRow.appendChild(el('span', { className: 'diff-rm', style: 'background:none;font-size:11px' }, `-${commit.lines_removed}`));
        header.appendChild(metaRow);

        section.appendChild(header);

        // Diff hunks (collapsed by default)
        const diffBody = el('div', { style: 'display:none;padding-top:8px;padding-bottom:8px' });
        renderDiffHunks(commit.hunks, diffBody);
        section.appendChild(diffBody);

        // Toggle on click
        header.addEventListener('click', () => {
          const isOpen = diffBody.style.display !== 'none';
          diffBody.style.display = isOpen ? 'none' : 'block';
          chevron.textContent = isOpen ? '▶' : '▼';
        });

        container.appendChild(section);
      });
    } catch (e) {
      container.innerHTML = '';
      container.appendChild(el('div', { className: 'empty-state' }, el('p', null, `Diff error: ${e.message}`)));
    }
  }

  // ── Session Detail (Tasks 2.11/2.12) ─────────────
  route('/sessions/:id', async (params) => {
    state.currentPage = 'session';
    showLoading();

    try {
      const session = await api.get(`/sessions/${params.id}`);

      setBreadcrumb([
        { text: 'Runs', href: '#/' },
        session.run_id
          ? { text: `Run ${session.run_id.slice(0, 8)}`, href: `#/runs/${session.run_id}` }
          : null,
        { text: `Session ${params.id.slice(0, 8)}` },
      ].filter(Boolean));

      const files = session.files_changed || [];
      const messages = session.conversation || [];

      // Build directory tree from session files
      const dirMap = {};
      files.forEach((f) => {
        const dir = f.path.lastIndexOf('/') >= 0
          ? f.path.slice(0, f.path.lastIndexOf('/'))
          : '.';
        if (!dirMap[dir]) dirMap[dir] = { directory: dir, files: [], total_lines_added: 0, total_lines_removed: 0 };
        dirMap[dir].files.push({
          path: f.path,
          change_type: (f.change_type || '').toLowerCase(),
          touch_count: 1,
          lines_added: f.lines_added || 0,
          lines_removed: f.lines_removed || 0,
          discussed: f.discussed_in_conversation,
        });
        dirMap[dir].total_lines_added += f.lines_added || 0;
        dirMap[dir].total_lines_removed += f.lines_removed || 0;
      });
      const sessionDirTree = Object.values(dirMap).sort((a, b) => a.directory.localeCompare(b.directory));

      const tabs = [
        { label: 'Timeline' },
        { label: 'Changes' },
        { label: 'Conversation' },
        { label: 'Diff' },
      ];

      // Adaptive default: <30 files → Timeline (0), 30+ → Changes (1)
      const defaultTab = files.length >= 30 ? 1 : 0;

      function renderSessionTab(index) {
        setTabBar(tabs, index, renderSessionTab);
        const content = el('div', { className: 'mt-16' });

        switch (index) {
          case 0: // Timeline — show session summary + file list
            content.appendChild(renderSessionOverview(session));
            break;
          case 1: // Changes — directory card grid
            content.appendChild(renderChanges(
              { files_changed: files.map((f) => ({
                path: f.path,
                change_type: (f.change_type || '').toLowerCase(),
                touch_count: 1,
                total_lines_added: f.lines_added || 0,
                total_lines_removed: f.lines_removed || 0,
                discussed_in_conversation: f.discussed_in_conversation,
              })) },
              sessionDirTree
            ));
            break;
          case 2: // Conversation
            const convContainer = el('div');
            content.appendChild(convContainer);
            loadConversation(params.id, convContainer);
            break;
          case 3: // Diff — show file changes
            content.appendChild(renderSessionDiff(session));
            break;
        }

        setMain(content);
      }

      renderSessionTab(defaultTab);
      hideFooter();

      clearKeys();
      registerKeys({
        Escape: () => history.back(),
      });
      // Tab keys
      for (let i = 1; i <= 4; i++) {
        registerKeys({ [String(i)]: () => renderSessionTab(i - 1) });
      }
      state.tabCount = 4;
    } catch (e) {
      showError(e.message);
    }
  });

  function renderSessionOverview(session) {
    const frag = el('div', { className: 'flex flex-col gap-16' });
    const files = session.files_changed || [];
    const outcome = typeof session.outcome === 'string' ? session.outcome : (session.outcome?.type || 'unknown');

    // Summary card
    const summaryCard = el('div', { className: 'card' },
      el('div', { className: 'flex items-center justify-between mb-8' },
        el('div', { className: 'flex items-center gap-8' },
          el('strong', null, 'Session'),
          el('span', { className: 'mono text-muted', style: 'font-size:12px' }, session.id),
          session.slug ? el('span', { className: 'text-secondary', style: 'font-size:12px' }, session.slug) : null
        ),
        el('span', {
          className: `badge ${outcome === 'success' ? 'badge-ok' : outcome === 'test_failure' || outcome === 'build_failure' ? 'badge-error' : 'badge-muted'}`
        }, outcome)
      ),
      el('div', { className: 'flex gap-16 text-secondary', style: 'font-size:12px' },
        el('span', null, `${files.length} files`),
        el('span', null, `${(session.conversation || []).length} messages`),
        el('span', null, formatDuration(session.duration_seconds || 0)),
        el('span', null, `${(session.commands || []).length} commands`)
      )
    );
    frag.appendChild(summaryCard);

    // Unexplained files
    const unexplained = files.filter((f) => f.discussed_in_conversation === false);
    if (unexplained.length) {
      frag.appendChild(
        el('div', { className: 'banner banner-warn' },
          el('strong', null, `${unexplained.length} unexplained files`),
          el('div', { className: 'mt-8', style: 'font-size:12px' },
            unexplained.map((f) => el('div', { className: 'mono' }, f.path))
          )
        )
      );
    }

    // File list
    if (files.length) {
      const filesCard = el('div', { className: 'card' },
        el('strong', { className: 'mb-8', style: 'display:block' }, 'Files Changed')
      );
      files.forEach((f) => {
        const changeColor = (f.change_type || '').toLowerCase().includes('created') ? 'text-green'
          : (f.change_type || '').toLowerCase().includes('deleted') ? 'text-red' : 'text-secondary';
        filesCard.appendChild(
          el('div', { className: 'flex items-center justify-between', style: 'font-size:12px;padding:2px 0' },
            el('span', { className: `mono ${changeColor}` }, f.path),
            el('span', { className: 'text-muted' }, `+${f.lines_added || 0} -${f.lines_removed || 0}`)
          )
        );
      });
      frag.appendChild(filesCard);
    }

    return frag;
  }

  function renderSessionDiff(session) {
    const files = session.files_changed || [];
    if (!files.length) {
      return el('div', { className: 'empty-state' }, el('p', null, 'No files changed.'));
    }

    // Show diffs from session if available
    const diffs = session.diffs || [];
    if (!diffs.length) {
      const frag = el('div', { className: 'flex flex-col gap-8' });
      frag.appendChild(el('div', { className: 'text-muted mb-8' }, 'No inline diff data available. File summary:'));
      files.forEach((f) => {
        frag.appendChild(
          el('div', { className: 'mono', style: 'font-size:12px' },
            `${(f.change_type || '').charAt(0).toUpperCase()} ${f.path}  +${f.lines_added || 0} -${f.lines_removed || 0}`)
        );
      });
      return frag;
    }

    const frag = el('div', { className: 'flex flex-col gap-16' });
    diffs.forEach((h) => {
      const block = el('div');
      block.appendChild(
        el('div', { className: 'mono', style: 'font-size:12px;font-weight:600;padding:4px 0' }, h.path)
      );
      const pre = el('div', { className: 'diff-block' });
      (h.diff || '').split('\n').forEach((line) => {
        const lineEl = document.createElement('div');
        if (line.startsWith('+')) lineEl.className = 'diff-add';
        else if (line.startsWith('-')) lineEl.className = 'diff-rm';
        else if (line.startsWith('@@') || line.startsWith('diff ')) lineEl.className = 'diff-hdr';
        lineEl.textContent = line;
        pre.appendChild(lineEl);
      });
      block.appendChild(pre);
      frag.appendChild(block);
    });
    return frag;
  }

  // ── Boot ────────────────────────────────────────
  window.addEventListener('hashchange', onHashChange);
  window.addEventListener('DOMContentLoaded', () => {
    onHashChange();
  });

  // Export for later modules
  window.Chronicle = {
    api,
    navigate,
    el,
    $,
    $$,
    setMain,
    setBreadcrumb,
    setTabBar,
    showFooter,
    hideFooter,
    showLoading,
    showError,
    setupListNav,
    setupDetailNav,
    clearKeys,
    registerKeys,
    state,
    timeAgo,
    formatDuration,
    runTypeIcon,
    runTypeLabel,
    outcomeBadge,
    reviewBadge,
    formatOutcomeType,
  };
})();
