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
    if (sec < 86400) return `${Math.floor(sec / 3600)}h ago`;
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

  // ── Pages (stubs — filled in by later tasks) ───
  // Task 2.4 will replace this with the full run list
  route('/', async () => {
    state.currentPage = 'list';
    hideFooter();
    setBreadcrumb([{ text: 'Runs' }]);
    setTabBar([], 0, () => {});
    showLoading();

    try {
      const runs = await api.get('/runs?sort_by=started_at&sort_order=desc');

      if (!runs.length) {
        setMain(
          el('div', { className: 'empty-state' },
            el('h2', null, 'No runs found'),
            el('p', null, 'Run `chronicle ingest` to import Claude Code sessions.')
          )
        );
        return;
      }

      const container = el('div', { className: 'flex flex-col gap-8' });

      runs.forEach((run) => {
        const card = el(
          'div',
          {
            className: 'card run-card',
            onclick: () => navigate(`#/runs/${run.id}`),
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
          )
        );
        container.appendChild(card);
      });

      setMain(container);
      setupListNav(runs, (run) => navigate(`#/runs/${run.id}`));
    } catch (e) {
      showError(e.message);
    }
  });

  // Task 2.5–2.9 will replace this with the full run detail
  route('/runs/:id', async (params) => {
    state.currentPage = 'run';
    showLoading();

    try {
      const run = await api.get(`/runs/${params.id}`);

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

      let currentTab = 0;

      function renderTab(index) {
        currentTab = index;
        setTabBar(tabs, index, renderTab);

        const content = el('div', { className: 'mt-16' });

        switch (index) {
          case 0: // Overview
            content.appendChild(renderRunOverview(run));
            break;
          case 1: // Timeline
            content.appendChild(
              el('div', { className: 'empty-state' },
                el('p', null, 'Timeline view — coming soon'))
            );
            break;
          case 2: // Changes
            content.appendChild(
              el('div', { className: 'empty-state' },
                el('p', null, 'Changes view — coming soon'))
            );
            break;
          case 3: // Conversation
            content.appendChild(
              el('div', { className: 'empty-state' },
                el('p', null, 'Conversation view — coming soon'))
            );
            break;
          case 4: // Diff
            content.appendChild(
              el('div', { className: 'empty-state' },
                el('p', null, 'Diff view — coming soon'))
            );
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

  function renderRunOverview(run) {
    const frag = el('div', { className: 'flex flex-col gap-16' });

    // Outcome summary
    const stats = run.stats || {};
    const outcomeCard = el('div', { className: 'card' },
      el('div', { className: 'flex items-center justify-between mb-8' },
        el('strong', null, 'Outcome'),
        outcomeBadge(
          run.outcome?.type || formatOutcomeType(run.outcome),
          stats.sessions_passed || 0,
          stats.sessions_failed || 0
        )
      ),
      el('div', { className: 'flex gap-16 text-secondary', style: 'font-size:12px' },
        el('span', null, `${run.session_ids?.length || 0} sessions`),
        el('span', null, `${stats.total_files_changed || 0} files`),
        el('span', null,
          `+${stats.total_lines_added || 0} -${stats.total_lines_removed || 0}`),
        el('span', null, formatDuration(run.duration_seconds || 0)),
        el('span', null,
          `${((stats.total_tokens_in || 0) / 1000).toFixed(0)}k in / ${((stats.total_tokens_out || 0) / 1000).toFixed(0)}k out`)
      )
    );
    frag.appendChild(outcomeCard);

    // Unexplained changes banner
    if (run.unexplained_files?.length) {
      const banner = el('div', { className: 'banner banner-warn' },
        el('strong', null,
          `${run.unexplained_files.length} unexplained file${run.unexplained_files.length > 1 ? 's' : ''}`),
        el('div', { className: 'mt-8', style: 'font-size:12px' },
          run.unexplained_files.map((f) =>
            el('div', { className: 'mono' }, f)
          )
        )
      );
      frag.appendChild(banner);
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

  // Session detail stub (Task 2.11/2.12)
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

      setTabBar([], 0, () => {});

      const content = el('div', { className: 'card' },
        el('div', { className: 'mb-8' },
          el('strong', null, 'Session '),
          el('span', { className: 'mono text-secondary' }, params.id)
        ),
        el('div', { className: 'text-secondary', style: 'font-size:12px' },
          el('div', null, `Outcome: ${session.outcome || 'unknown'}`),
          el('div', null, `Files: ${session.files_changed?.length || 0}`),
          el('div', null, `Messages: ${session.conversation?.length || 0}`),
          el('div', null, `Duration: ${formatDuration(session.duration_seconds || 0)}`)
        )
      );
      setMain(content);
      hideFooter();

      clearKeys();
      registerKeys({ Escape: () => history.back() });
    } catch (e) {
      showError(e.message);
    }
  });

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
