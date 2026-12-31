// The report page's script. It runs the tabs, the topic filter and the
// finder, keeps track of the chosen pull request, draws the review order
// one lane at a time, and draws the views in their tabs (the work graph,
// the overlap of duplicates, the stack tree, the reach map and the merge
// plans' diagrams) from the JSON in #views-data and #rows-data. What each
// view shows and folds, and every row's text, are decided in Rust
// (src/views.rs and src/report/html.rs); this script only lays them out
// and draws them. Rows are drawn a page at a time as the reader scrolls,
// so a lane of thousands opens at once. It is a plain script rather than
// a module, so the page works when opened from disk. Text from the data
// only ever becomes text nodes, never markup, except a row's details,
// which Rust writes as markup with every text in it escaped, as it does
// the rest of the page.
(function () {
  'use strict';
  const dataNode = document.getElementById('views-data');
  const rowsNode = document.getElementById('rows-data');
  const controls = document.getElementById('controls');
  const nav = document.querySelector('nav.tabs');
  const bar = document.querySelector('.bar');
  if (!dataNode || !rowsNode || !controls || !nav || !bar) return;
  const V = JSON.parse(dataNode.textContent);
  const R = JSON.parse(rowsNode.textContent);
  document.documentElement.classList.add('js');

  const TABS = [...document.querySelectorAll('main > section.tab')].map((sec) => sec.id);
  const LANES = Object.keys(V.lanes);
  const apps = {
    review: ['app-review', null],
    graph: ['app-graph', graphView],
    duplicates: ['app-duplicates', overlapView],
    stacks: ['app-stacks', treeView],
    reach: ['app-reach', reachView],
  };
  const tagged = [...document.querySelectorAll('[data-topics]')];
  // A problem's issues, each shown only under its own topics.
  const issueTagged = [...document.querySelectorAll('[data-issue-topics]')];
  const counted = [...document.querySelectorAll('nav.tabs .count, .shown')];
  const firstOnly = [...document.querySelectorAll('[data-first]')];
  const tallies = [...document.querySelectorAll('.tally')];
  for (const c of counted) c.dataset.total = c.textContent;
  const state = {
    tab: 'overview',
    topic: null,
    lane: null, // the lane the review order shows; by default the chosen PR's
    pr: null,
    sort: { key: 'place', dir: 1 },
    shown: 0, // how many rows of the lane are drawn
    expanded: new Set(), // rows whose details are open
    open: new Set(), // graph folds expanded
    allGroups: false,
    overlap: null,
    region: null,
    upset: new Set(), // UpSets with every intersection shown
    tree: new Set(), // tree nodes with every child shown
    code: new Set(), // reach map folds expanded
    chains: false, // whether the reach map shows how each end point is reached
    z: 1, // the zoom: 0 tags, 1 lines, 2 gists, 3 summaries, 4 facts; between them too
  };

  // Building elements.

  const SVGNS = 'http://www.w3.org/2000/svg';
  function set(e, attrs) {
    for (const k in attrs || {}) {
      const v = attrs[k];
      if (v == null || v === false) continue;
      if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
      else e.setAttribute(k, v === true ? '' : String(v));
    }
  }
  function add(e, kids) {
    for (const k of kids.flat(Infinity)) {
      if (k == null || k === false) continue;
      e.append(k instanceof Node ? k : document.createTextNode(String(k)));
    }
    return e;
  }
  function h(tag, attrs, ...kids) {
    const e = document.createElement(tag);
    set(e, attrs);
    return add(e, kids);
  }
  function s(tag, attrs, ...kids) {
    const e = document.createElementNS(SVGNS, tag);
    set(e, attrs);
    return add(e, kids);
  }
  // A focusable SVG element that acts like a button.
  function clickable(e, label, act) {
    set(e, { tabindex: 0, role: 'button', 'aria-label': label });
    e.append(s('title', {}, label));
    e.addEventListener('click', act);
    e.addEventListener('keydown', (ev) => {
      if (ev.key === 'Enter' || ev.key === ' ') {
        ev.preventDefault();
        act();
      }
    });
    return e;
  }

  // Text helpers.

  const pr = (n) => V.prs[n];
  const row = (n) => R.rows[n];
  const plural = (n, word) => n + ' ' + word + (n === 1 ? '' : 's');
  const letter = (tier) => tier.charAt(0).toUpperCase();
  const capital = (word) => word.charAt(0).toUpperCase() + word.slice(1);
  const numbered = (ns) => ns.map((n) => '#' + n).join(', ');
  // What stands for a pull request or an issue: its written line when it
  // has one, else its title.
  const headline = (d) => (d.ladder && d.ladder.rungs[1]) || d.title;
  // The attributes of the span that shows a pull request's headline: the
  // title as written as its tooltip, or, when the title stands in for a
  // line not yet written, the mark and its reason.
  const headlineAttrs = (d, attrs) => Object.assign(attrs, d.unwritten
    ? { title: V.unwritten[d.unwritten], 'data-unwritten': d.unwritten }
    : { title: d.title });
  const issueLine = (n, d) => (V.issue_ladders[n] && V.issue_ladders[n].rungs[1]) || d.title;
  function short(text, max) {
    return text.length > max ? text.slice(0, max - 3) + '...' : text;
  }
  function lines(n) {
    if (n >= 10000) return Math.round(n / 1000) + 'k lines';
    if (n >= 1000) return (n / 1000).toFixed(1) + 'k lines';
    return plural(n, 'line');
  }
  function and(words) {
    if (words.length < 2) return words.join('');
    return words.slice(0, -1).join(', ') + ' and ' + words[words.length - 1];
  }
  function types(d) {
    if (!d.types.length) return 'no type';
    return d.types[0] + (d.types.length > 1 ? ' +' + (d.types.length - 1) : '');
  }
  function badge(tier) {
    return h('span', { class: 'tier ' + tier, title: tier + ' risk' }, h('b', {}, letter(tier)));
  }
  // A link to a term's definition, which shows on hover or tap.
  function term(id, ...text) {
    return h('a', { class: 'term', href: '#term-' + id }, ...text);
  }
  // Each lane's PRs in review order, sorted once.
  const NUMBERS = Object.keys(V.prs).map(Number);
  const byLane = {};
  for (const n of NUMBERS) (byLane[pr(n).lane] = byLane[pr(n).lane] || []).push(n);
  for (const l in byLane) byLane[l].sort((a, b) => pr(a).rank - pr(b).rank);

  // The topic filter. Each topic's views are built in Rust, and each
  // element of the page's lists says which topics it is shown under.

  const topicView = () => (state.topic ? V.topics.find((t) => t.name === state.topic) : null);
  const G = () => (topicView() || V).graph;
  const T = () => (topicView() || V).tree;
  // How many of the topic's PRs are in each lane. That isn't the number
  // under the lane's root in the tree, which also contains PRs from other
  // lanes that are stacked on its PRs.
  const L = () => (topicView() || V).lanes;
  const inTopic = (n) => !state.topic || pr(n).topics.includes(state.topic);
  const has = (topics) => !state.topic || topics.split(' ').includes(state.topic);
  const shows = (el) => has(el.dataset.topics);
  // An entry counts as one, and a problem as the number of its issues
  // shown.
  const weight = (el) => {
    const issues = el.querySelectorAll('[data-issue-topics]');
    return issues.length ? [...issues].filter((p) => !p.hidden).length : 1;
  };

  // The page's lists, shown or hidden for the topic. Only a new topic
  // needs this, so it runs once per topic.
  let filtered;
  // What else to do once the topic filter has hidden and shown its rows.
  const afterFilter = [];
  function filter() {
    if (filtered === state.topic) return;
    filtered = state.topic;
    for (const el of tagged) el.hidden = !shows(el);
    for (const el of issueTagged) el.hidden = !has(el.dataset.issueTopics);
    // The overview's lists contain the first few PRs of each topic; show only
    // the first few that the filter leaves. Their counts show the topic's
    // numbers.
    for (const list of firstOnly) {
      const first = Number(list.dataset.first);
      let left = first;
      for (const li of list.querySelectorAll('li[data-topics]')) {
        if (li.hidden) continue;
        if (left > 0) left--;
        else li.hidden = true;
      }
      list.querySelector('li.empty').hidden = left < first;
    }
    for (const t of tallies) {
      const of = {};
      for (const pair of t.dataset.byTopic.split(' ').filter(Boolean)) {
        const at = pair.lastIndexOf('=');
        of[pair.slice(0, at)] = pair.slice(at + 1);
      }
      t.textContent = state.topic ? of[state.topic] || '0' : t.dataset.all;
    }
    const t = topicView();
    for (const c of counted) {
      const link = c.closest('a');
      const where = link && link.closest('nav') ? document.getElementById(link.hash.slice(1)) : c.closest('section');
      let n;
      if (where.id === 'review') n = t ? t.changes : NUMBERS.length;
      // A plan's list repeats pull requests counted above it.
      else n = [...where.querySelectorAll('[data-topics]')].filter((el) => !el.hidden && !el.closest('.project-plan')).reduce((sum, el) => sum + weight(el), 0);
      c.textContent = state.topic && !c.closest('nav') ? n + ' of ' + c.dataset.total : String(n);
    }
    for (const f of afterFilter) f();
  }

  // State, kept in the URL: #tab=graph&topic=core-training&pr=3668.

  function readHash() {
    let hash = location.hash.slice(1);
    try {
      hash = decodeURIComponent(hash);
    } catch (e) {
      // Not valid percent-encoding: use the hash as it is.
    }
    // A link to a row (#pr-3668) or a lane (#lane-fast) of the review order,
    // which the script draws.
    const prRow = /^pr-(\d+)$/.exec(hash);
    if (prRow && pr(prRow[1])) {
      goToRow(Number(prRow[1]));
      return;
    }
    const lane = /^lane-(\w+)$/.exec(hash);
    if (lane && LANES.includes(lane[1])) {
      state.tab = 'review';
      state.lane = lane[1];
      writeHash();
      render();
      window.scrollTo(0, 0);
      return;
    }
    const target = /^[\w-]+$/.test(hash) ? document.getElementById(hash) : null;
    if (target) {
      // A link to a part of the page: a tab, a plan, a check, a cluster or
      // a term. Open its tab, and drop the topic filter if it hides the
      // target.
      const tab = target.closest('section.tab');
      if (tab) state.tab = tab.id;
      const item = target.closest('[data-topics]');
      const issue = target.closest('[data-issue-topics]');
      if ((item && !shows(item)) || (issue && !has(issue.dataset.issueTopics))) setTopic(null, false);
      // A row that the "may close" toggle hides: lift the toggle.
      const row = target.closest('tr[id^="issue-"]');
      const only = document.getElementById('only-close');
      if (row && only && only.checked && !row.hasAttribute('data-close')) {
        only.checked = false;
        only.dispatchEvent(new Event('change'));
      }
      // Repeated code that the filter of end points hides: show all of it.
      const pick = document.getElementById('repeat-class');
      if (pick && pick.value !== '' && target.closest('.off-class')) {
        pick.value = '';
        pick.dispatchEvent(new Event('change'));
      }
      // A term the current tab's help leaves out: show it anyway.
      const term = target.closest('#help [data-tabs]');
      if (term) term.classList.add('asked');
      // A term in the closed help: open it, since the contents of a closed
      // details element have no box to scroll to.
      for (let d = target.closest('details'); d; d = d.parentElement.closest('details')) d.open = true;
      writeHash();
      render();
      if (target === tab) window.scrollTo(0, 0);
      else reveal(target);
      return;
    }
    const params = new URLSearchParams(hash);
    const tab = params.get('tab') || 'overview';
    state.tab = TABS.includes(tab) ? tab : 'overview';
    const z = params.has('z') ? Number(params.get('z')) : NaN;
    state.z = z >= Z_MIN && z <= Z_MAX ? Math.round(z * 100) / 100 : Z_HOME;
    const topic = params.get('topic');
    setTopic(V.topics.some((t) => t.name === topic) ? topic : null, false);
    state.lane = LANES.includes(params.get('lane')) ? params.get('lane') : null;
    const n = Number(params.get('pr'));
    state.pr = null;
    if (n && pr(n)) choose(n);
    // A link to a row in the form the address bar shows
    // (#tab=review&pr=N): open and show the row.
    if (state.tab === 'review' && state.pr) {
      goToRow(state.pr);
      return;
    }
    writeHash();
    render();
    if (state.tab === 'together' && state.lane) {
      const card = document.getElementById('plan-' + state.lane);
      if (card) reveal(card);
    }
  }
  // Scrolls a part of the page into view below the bar: to the middle of
  // the window, or to the top if it is too tall for that.
  function reveal(target) {
    const room = window.innerHeight - bar.offsetHeight;
    const top = target.getBoundingClientRect().top + window.scrollY - bar.offsetHeight;
    const extra = target.offsetHeight < room ? (room - target.offsetHeight) / 3 : 8;
    window.scrollTo(0, Math.max(0, top - extra));
  }
  // The tab is written whenever anything else is, so a link opens the
  // same tab.
  function writeHash() {
    const parts = [];
    if (state.topic) parts.push('topic=' + encodeURIComponent(state.topic));
    if ((state.tab === 'review' || state.tab === 'together') && state.lane) parts.push('lane=' + state.lane);
    if (state.pr) parts.push('pr=' + state.pr);
    if (state.z !== Z_HOME) parts.push('z=' + Number(state.z.toFixed(2)));
    if (state.tab !== 'overview' || parts.length) parts.unshift('tab=' + state.tab);
    const hash = parts.length ? '#' + parts.join('&') : location.pathname + location.search;
    history.replaceState(null, '', hash);
  }

  // A chosen PR is always inside the topic filter: choosing one outside it
  // drops the filter.
  function choose(n) {
    if (!inTopic(n)) setTopic(null, false);
    state.pr = n;
    state.overlap = null;
    state.region = null;
    revealGraph(n);
    revealTree(n);
  }
  function select(n) {
    choose(n);
    writeHash();
    render();
    const box = document.querySelector('#app-stacks .tree-box');
    const sel = box && box.querySelector('.row.selected');
    if (sel) box.scrollTop = sel.offsetTop - box.clientHeight / 2;
  }
  // Opens a PR's row in the review order: its lane, drawn down to it, with
  // its details open, in the middle of the window.
  function goToRow(n) {
    choose(n);
    state.tab = 'review';
    state.lane = pr(n).lane;
    state.expanded.add(n);
    reviewKey = null;
    writeHash();
    render();
    const tr = document.getElementById('pr-' + n);
    if (tr) reveal(tr);
  }
  function clear() {
    state.pr = null;
    writeHash();
    render();
  }
  // A new filter starts with its views folded, and keeps the chosen PR if
  // the PR is in the topic.
  function setTopic(topic, draw = true) {
    if (topic === state.topic) return;
    state.topic = topic || null;
    state.open.clear();
    state.allGroups = false;
    state.tree.clear();
    state.overlap = null;
    state.region = null;
    if (state.pr && !inTopic(state.pr)) state.pr = null;
    if (state.pr) {
      revealGraph(state.pr);
      revealTree(state.pr);
    }
    if (draw) {
      writeHash();
      render();
    }
  }
  function showTab(tab) {
    state.tab = tab;
    writeHash();
    render();
    window.scrollTo(0, 0);
  }

  function render() {
    rungList = null;
    draw();
    rungList = null;
    applyZoom(state.z);
  }
  function draw() {
    for (const id of TABS) document.getElementById(id).hidden = id !== state.tab;
    const more = nav.querySelector('details.more');
    let inMore = null;
    for (const a of nav.querySelectorAll('a')) {
      const here = a.hash === '#' + state.tab;
      if (here) a.setAttribute('aria-current', 'page');
      else a.removeAttribute('aria-current');
      if (here && a.closest('.menu')) inMore = a;
    }
    // The help shows the current tab's part, under the tab's name.
    const helpBox = document.getElementById('help');
    if (helpBox) {
      helpBox.dataset.tab = state.tab;
      const link = nav.querySelector('a[href="#' + state.tab + '"]');
      if (link) helpBox.querySelector('.help-tab').textContent = link.firstChild.textContent.trim();
    }
    // A tab under More shows its name in the bar while it is open.
    more.querySelector('summary').firstChild.textContent = inMore ? inMore.firstChild.textContent.trim() : 'More';
    more.classList.toggle('current', !!inMore);
    filter();
    drawControls();
    if (state.tab === 'together') drawPlans();
    const app = apps[state.tab];
    const box = app && document.getElementById(app[0]);
    if (!box) return;
    if (state.tab === 'review') {
      drawReview(box);
      return;
    }
    const scroll = {};
    for (const b of box.querySelectorAll('[data-scroll]')) scroll[b.dataset.scroll] = [b.scrollTop, b.scrollLeft];
    box.hidden = false;
    box.replaceChildren();
    add(box, [app[1]()]);
    for (const b of box.querySelectorAll('[data-scroll]')) {
      const at = scroll[b.dataset.scroll];
      if (at) [b.scrollTop, b.scrollLeft] = at;
    }
  }

  // The controls in the bar: the topic picker, the finder, the chosen PR
  // and the help. They are built once, so redrawing doesn't interrupt
  // typing in them. On a narrow screen they fold behind a button.

  const topicPicker = h('select', { id: 'topic', 'aria-label': 'Topic', onchange: (e) => setTopic(e.target.value) },
    h('option', { value: '' }, 'All topics'),
    V.topics.map((t) => h('option', { value: t.name }, t.name + ' (' + t.changes + ')')));
  const finder = h('input', {
    id: 'find', type: 'search', placeholder: 'Find #number or title', autocomplete: 'off', spellcheck: 'false',
    role: 'combobox', 'aria-label': 'Find a pull request', 'aria-autocomplete': 'list', 'aria-expanded': 'false',
    'aria-controls': 'found',
  });
  const found = h('ul', { id: 'found', role: 'listbox', 'aria-label': 'Pull requests found', hidden: true });
  const chip = h('span', { class: 'chip' });
  const icon = (d) => s('svg', { width: 16, height: 16, viewBox: '0 0 16 16', 'aria-hidden': 'true' },
    s('path', { d: d, fill: 'none', stroke: 'currentColor', 'stroke-width': 1.6, 'stroke-linecap': 'round' }));
  const helpButton = h('button', {
    type: 'button', class: 'icon', title: 'How to read this page', 'aria-label': 'How to read this page',
    onclick: () => toggleHelp(),
  }, '?');
  const searchButton = h('button', {
    type: 'button', class: 'icon search', title: 'Topic and finder', 'aria-label': 'Topic and finder',
    'aria-expanded': 'false',
    onclick: () => {
      const open = bar.classList.toggle('show-controls');
      searchButton.setAttribute('aria-expanded', String(open));
      if (open) finder.focus();
    },
  }, icon('M7 2.5a4.5 4.5 0 1 1 0 9a4.5 4.5 0 0 1 0-9zM10.3 10.3L14 14'));

  // The finder: every word typed must be in the title, or the number must
  // start with what is typed. The best matches come first: the number
  // itself, then titles with the words whole and together, then those in
  // the chosen topic, then the earliest in review order.
  const TITLES = Object.fromEntries(NUMBERS.map((n) => [n, (pr(n).title + ' ' + headline(pr(n))).toLowerCase()]));
  const LANE_ORDER = Object.fromEntries(LANES.map((l, i) => [l, i]));
  const escaped = (w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  function matches(text) {
    const want = text.trim().toLowerCase().replace(/^#/, '');
    if (!want) return [];
    const words = want.split(/\s+/);
    const whole = words.map((w) => new RegExp('(^|[^a-z0-9_])' + escaped(w) + '($|[^a-z0-9_])'));
    const digits = /^\d+$/.test(want);
    const out = [];
    for (const n of NUMBERS) {
      const title = TITLES[n];
      let score;
      if (digits && String(n) === want) score = 1000;
      else if (digits && String(n).startsWith(want)) score = 500;
      else if (words.every((w) => title.includes(w))) {
        score = 100 + (title.includes(want) ? 20 : 0);
        for (const re of whole) if (re.test(title)) score += 10;
      } else continue;
      if (state.topic && inTopic(n)) score += 5;
      out.push([score, n]);
    }
    out.sort((a, b) => b[0] - a[0] || LANE_ORDER[pr(a[1]).lane] - LANE_ORDER[pr(b[1]).lane] || pr(a[1]).rank - pr(b[1]).rank);
    return out.slice(0, 8).map((m) => m[1]);
  }
  let hits = [];
  let active = 0;
  let typed = 0;
  function suggest() {
    typed = 0;
    hits = matches(finder.value);
    active = 0;
    drawFound();
  }
  function drawFound() {
    const open = hits.length > 0 || finder.value.trim() !== '';
    found.hidden = !open;
    finder.setAttribute('aria-expanded', String(open));
    found.replaceChildren(...hits.map((n, i) => {
      const d = pr(n);
      return h('li', {
        role: 'option', id: 'found-' + n, 'aria-selected': String(i === active),
        onmousedown: (e) => { e.preventDefault(); pick(n); },
      }, badge(d.tier), ' ', h('b', {}, '#' + n), ' ', h('span', headlineAttrs(d, { class: 'title' }), headline(d)),
      h('small', {}, d.lane + ' ' + d.rank));
    }));
    if (open && !hits.length) found.append(h('li', { class: 'none' }, 'No pull request matches.'));
    if (hits.length) finder.setAttribute('aria-activedescendant', 'found-' + hits[active]);
    else finder.removeAttribute('aria-activedescendant');
  }
  function closeFound() {
    hits = [];
    found.hidden = true;
    finder.setAttribute('aria-expanded', 'false');
  }
  // A chosen PR opens in the view that shows it, or else at its row.
  function pick(n) {
    finder.value = '';
    closeFound();
    finder.blur();
    bar.classList.remove('show-controls');
    if (['graph', 'stacks', 'reach', 'duplicates'].includes(state.tab)) select(n);
    else goToRow(n);
  }
  finder.addEventListener('input', () => {
    // At most one search a frame, however fast the typing.
    if (!typed) typed = requestAnimationFrame(suggest);
  });
  finder.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (typed) suggest();
      if (!hits.length) return;
      active = (active + (e.key === 'ArrowDown' ? 1 : hits.length - 1)) % hits.length;
      drawFound();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (typed) suggest();
      if (hits.length) pick(hits[active]);
    } else if (e.key === 'Escape') {
      closeFound();
    }
  });
  finder.addEventListener('blur', () => setTimeout(closeFound, 100));
  finder.addEventListener('focus', () => { if (finder.value.trim()) suggest(); });

  function drawControls() {
    if (controls.hidden) {
      controls.append(zoomer, topicPicker, h('span', { class: 'finder' }, finder, found), chip);
      controls.hidden = false;
      bar.querySelector('.bar-in').append(searchButton, helpButton);
    }
    topicPicker.value = state.topic || '';
    drawZoom();
    chip.hidden = !state.pr;
    if (state.pr) {
      const d = pr(state.pr);
      chip.replaceChildren(
        h('a', { href: '#pr-' + state.pr, title: 'Chosen: #' + state.pr + ' ' + d.title }, badge(d.tier), ' #' + state.pr),
        h('button', { type: 'button', class: 'x', 'aria-label': 'Choose none', title: 'Choose none', onclick: clear }, '\u00d7'));
    }
    const t = topicView();
    note.hidden = !t;
    if (t) {
      note.replaceChildren('Topic ', h('b', {}, t.name), ': ', t.changes + ' of ' + NUMBERS.length + ' pull requests, ' +
        t.issues + ' of ' + Object.keys(V.issues).length + ' issues with a fix, ' +
        (t.unclaimed || 0) + ' of ' + (V.unclaimed || 0) + ' unclaimed. ',
      h('button', { type: 'button', class: 'link', onclick: () => setTopic(null) }, 'Show all topics'));
    }
  }
  const note = h('p', { id: 'topic-note', class: 'filtered', hidden: true });
  document.querySelector('main').prepend(note);

  // The review order: one lane at a time, a page of rows at a time, each
  // row on two lines with its details opening in place.

  const PAGE = 60;
  const SORTS = {
    place: { name: 'Place', term: 'place', dir: 1, key: (n) => pr(n).rank },
    time: { name: 'Review', term: 'effective-lines', dir: 1, key: (n) => pr(n).minutes },
    radius: { name: 'Blast radius', term: 'blast-radius', dir: -1, key: (n) => row(n).radius },
    votes: { name: 'Votes', term: 'votes', dir: -1, key: (n) => pr(n).votes },
  };
  function laneOf() {
    const counts = L();
    let lane = state.lane || (state.pr && pr(state.pr).lane);
    if (!LANES.includes(lane)) lane = LANES.find((l) => counts[l] > 0) || LANES[0];
    return lane;
  }
  function laneRows(lane) {
    const ns = (byLane[lane] || []).filter(inTopic);
    const { key, dir } = state.sort;
    if (key === 'place') return dir > 0 ? ns : ns.slice().reverse();
    const of = SORTS[key].key;
    return ns.slice().sort((a, b) => (of(a) - of(b)) * dir || pr(a).rank - pr(b).rank);
  }
  let reviewKey = null;
  let listed = [];
  let tbody = null;
  let footer = null;
  const sentinel = h('div', { class: 'sentinel', 'aria-hidden': 'true' });
  const pager = 'IntersectionObserver' in window
    ? new IntersectionObserver((seen) => { if (seen.some((e) => e.isIntersecting)) drawMore(PAGE); }, { rootMargin: '600px' })
    : null;
  function drawReview(box) {
    const lane = laneOf();
    const key = [lane, state.topic, state.sort.key, state.sort.dir].join('|');
    // The same lane, order and topic keeps its rows; only the chosen row
    // changes.
    if (key === reviewKey && tbody) {
      for (const tr of tbody.querySelectorAll('tr.chosen')) tr.classList.remove('chosen');
      const tr = state.pr && document.getElementById('pr-' + state.pr);
      if (tr) tr.classList.add('chosen');
      return;
    }
    reviewKey = key;
    listed = laneRows(lane);
    const counts = L();
    document.getElementById('lanes').replaceChildren(
      h('div', { class: 'lane-picker', role: 'tablist', 'aria-label': 'Lanes' },
        LANES.map((l) => h('button', {
          type: 'button', role: 'tab', 'aria-selected': String(l === lane),
          onclick: () => { state.lane = l; writeHash(); render(); window.scrollTo(0, 0); },
        }, capital(l) + ' ', h('span', { class: 'count' }, counts[l] || 0)))),
      h('p', { class: 'purpose' }, term('lane', capital(lane) + ' lane'), ': ', R.purpose[lane] || ''));
    const head = h('tr', {}, ['place', null, 'time', 'radius', 'votes'].map((k) => {
      if (!k) return h('th', { scope: 'col', class: 'pr' }, 'Pull request', h('small', {}, 'why it is here'));
      const sorted = state.sort.key === k;
      const dir = sorted ? state.sort.dir : SORTS[k].dir;
      return h('th', {
        scope: 'col', class: 'num ' + k, 'aria-sort': sorted ? (dir > 0 ? 'ascending' : 'descending') : 'none',
      }, h('button', {
        type: 'button', class: 'sort', title: 'Sort by ' + SORTS[k].name.toLowerCase(),
        onclick: () => {
          state.sort = { key: k, dir: sorted ? -state.sort.dir : SORTS[k].dir };
          render();
        },
      }, SORTS[k].name, h('span', { class: 'arrow', 'aria-hidden': 'true' }, sorted ? (dir > 0 ? ' \u2191' : ' \u2193') : '')),
      h('small', {}, term(SORTS[k].term, k === 'radius' ? 'of ' + R.of : k === 'time' ? 'estimated' : k === 'place' ? 'in lane' : 'thumbs-up')));
    }));
    tbody = h('tbody', {});
    tbody.addEventListener('click', onRowClick);
    footer = h('p', { class: 'shown-rows' });
    box.hidden = false;
    box.replaceChildren(
      h('table', { class: 'rows' }, h('colgroup', {},
        h('col', { class: 'c-place' }), h('col', {}), h('col', { class: 'c-time' }), h('col', { class: 'c-radius' }), h('col', { class: 'c-votes' })),
      h('thead', {}, head), tbody),
      footer, sentinel);
    state.shown = 0;
    // A chosen PR's row is drawn, with some after it.
    const at = state.pr ? listed.indexOf(state.pr) : -1;
    drawMore(Math.max(PAGE, at + 10));
    if (pager) {
      pager.disconnect();
      pager.observe(sentinel);
    }
  }
  function drawMore(count) {
    if (!tbody || state.shown >= listed.length) return;
    const end = Math.min(listed.length, state.shown + count);
    const rows = [];
    for (const n of listed.slice(state.shown, end)) {
      rows.push(rowEl(n));
      if (state.expanded.has(n)) rows.push(detailEl(n));
    }
    tbody.append(...rows);
    state.shown = end;
    rungList = null;
    applyZoom(state.z);
    footer.replaceChildren(listed.length
      ? (state.shown < listed.length ? 'Showing ' + state.shown + ' of ' + listed.length + '. ' : 'All ' + listed.length + ' shown.')
      : 'No pull requests in this lane' + (state.topic ? ' for this topic.' : '.'));
    if (state.shown < listed.length) {
      footer.append(h('button', { type: 'button', class: 'link', onclick: () => drawMore(listed.length) }, 'Show all'));
    }
  }
  // An item is shown by its written line when it has one (see the report's
  // Rungs), with the title as written in the tooltip.
  function rowEl(n) {
    const d = pr(n), r = row(n);
    const open = state.expanded.has(n);
    const tags = [];
    if (d.draft) tags.push(h('span', { class: 'tag' }, 'draft'), ' ');
    // What it waits for, except "draft", which already has a tag.
    for (const w of d.waiting || []) if (!(d.draft && w === 'draft')) tags.push(h('span', { class: 'tag' }, w), ' ');
    return h('tr', { class: 'row' + (open ? ' open' : '') + (n === state.pr ? ' chosen' : ''), id: 'pr-' + n, 'data-n': n },
      h('td', { class: 'place' }, h('button', {
        type: 'button', class: 'expand', 'aria-expanded': String(open), 'aria-label': 'Details of #' + n,
      }, String(d.rank))),
      h('td', { class: 'pr' },
        h('div', { class: 'line' }, badge(d.tier), ' ', h('a', { href: d.url }, '#' + n), ' ',
          h('span', headlineAttrs(d, { class: 'title rung', 'data-pr': n }), headline(d))),
        h('div', { class: 'why', title: r.why.join(' \u00b7 ') }, tags, r.why.join(' \u00b7 '))),
      h('td', { class: 'num time' }, r.time),
      h('td', { class: 'num radius', title: r.radius + ' of ' + R.of + ' ' + R.noun }, r.radius ? String(r.radius) : '-'),
      h('td', { class: 'num votes' }, String(d.votes)));
  }
  function detailEl(n) {
    const box = h('td', { colspan: 5 });
    // Rust writes the details as markup, with every text escaped.
    const t = document.createElement('template');
    t.innerHTML = row(n).detail;
    const wrap = h('div', { class: 'z-facts' });
    const d = pr(n);
    if (headline(d) !== d.title) wrap.append(h('p', { class: 'as-written' }, h('small', {}, 'Title as written: ' + d.title)));
    wrap.append(t.content);
    box.append(wrap);
    for (const d of box.querySelectorAll('details.overlaps')) {
      d.addEventListener('toggle', () => fillOverlaps(d), { once: true });
    }
    return h('tr', { class: 'detail' }, box);
  }
  // A row's overlaps, kept once for each pair in the rows' data, listed
  // the first time they are opened.
  let overlapsOf = null;
  function fillOverlaps(d) {
    if (!overlapsOf) {
      overlapsOf = new Map();
      R.overlaps.forEach((o, i) => {
        for (const n of [o[0], o[1]]) {
          if (!overlapsOf.has(n)) overlapsOf.set(n, []);
          overlapsOf.get(n).push(i);
        }
      });
    }
    const n = Number(d.dataset.pr);
    const list = d.querySelector('ul');
    for (const i of overlapsOf.get(n) || []) {
      const [a, b, files] = R.overlaps[i];
      const other = a === n ? b : a;
      const li = h('li', {}, h('a', { href: '#pr-' + other }, '#' + other), ': ');
      files.forEach(([file, items, more], k) => {
        if (k) li.append(', ');
        const shown = items.map((x) => R.names[x]).join(', ');
        li.append(h('code', {}, R.names[file]), ' (' + shown + (more ? ' and ' + more + ' more' : '') + ')');
      });
      list.append(li);
    }
  }
  function onRowClick(e) {
    if (e.target.closest('a, details, summary')) return;
    const tr = e.target.closest('tr.row');
    if (!tr) return;
    if (!e.target.closest('button') && window.getSelection && String(window.getSelection())) return;
    const n = Number(tr.dataset.n);
    const open = !state.expanded.has(n);
    if (open) {
      state.expanded.add(n);
      // Opening a row chooses its PR, for the other tabs.
      if (state.pr !== n) {
        state.pr = n;
        revealGraph(n);
        revealTree(n);
        writeHash();
        drawControls();
        for (const c of tbody.querySelectorAll('tr.chosen')) c.classList.remove('chosen');
        tr.classList.add('chosen');
      }
    } else {
      state.expanded.delete(n);
    }
    facts(tr, n, clamp01(state.z - SUMMARY));
    // Closed between the gist and the facts, the row shows the blocks the
    // zoom has reached.
    applyZoom(state.z);
  }
  // The merge plans: every plan is a card in the page. Without a topic the
  // lanes' cards show; with one, the topic's. A card's diagram is drawn
  // when it is opened.

  const cards = [...document.querySelectorAll('#plans > .plan')];
  const plansNote = h('p', { class: 'note' });
  if (cards.length) cards[0].before(plansNote);
  function drawPlans() {
    const scope = state.topic ? 'topic ' + state.topic : null;
    let any = false;
    for (const card of cards) {
      const show = scope ? card.dataset.plan === scope : !card.dataset.plan.startsWith('topic ');
      card.hidden = !show;
      any = any || show;
      const diagram = card.querySelector('details.diagram');
      if (show && diagram && diagram.open) drawDiagram(card);
    }
    plansNote.hidden = !state.topic;
    if (state.topic) {
      plansNote.replaceChildren(any ? 'The set for topic ' + state.topic + '. '
        : 'Topic ' + state.topic + ' has fewer than two pull requests to plan. ',
      h('button', { type: 'button', class: 'link', onclick: () => setTopic(null) }, 'Each lane\'s set instead'));
    }
  }
  for (const card of cards) {
    const diagram = card.querySelector('details.diagram');
    if (diagram) diagram.addEventListener('toggle', () => { if (diagram.open) drawDiagram(card); });
  }
  function drawDiagram(card) {
    const plan = V.together.find((p) => p.scope === card.dataset.plan);
    const box = card.querySelector('details.diagram .app');
    if (!plan || !box) return;
    box.replaceChildren();
    add(box, [planDiagram(plan)]);
  }

  // Tables whose columns sort (the unclaimed issues): a heading's button
  // orders the rows by that column, high first, and pressed again, low
  // first. Rows keep their written order as the tie-break.
  for (const table of document.querySelectorAll('table.sortable')) {
    const body = table.tBodies[0];
    const heads = [...table.querySelectorAll('th[data-key]')];
    for (const th of heads) {
      const button = th.querySelector('button.sort');
      if (!button) continue;
      button.addEventListener('click', () => {
        const key = th.dataset.key;
        const dir = th.getAttribute('aria-sort') === 'descending' ? 1 : -1;
        for (const other of heads) {
          other.setAttribute('aria-sort', other === th ? (dir < 0 ? 'descending' : 'ascending') : 'none');
          other.querySelector('.arrow').textContent = other === th ? (dir < 0 ? ' \u2193' : ' \u2191') : '';
        }
        const rows = [...body.rows];
        rows.sort((a, b) => (Number(a.dataset[key]) - Number(b.dataset[key])) * dir || Number(a.dataset.order) - Number(b.dataset.order));
        body.append(...rows);
      });
    }
  }

  // "Only the N that may close": the unclaimed issues' toggle hides the
  // other rows while it is on. Its N is the rows the topic filter leaves.
  const onlyClose = document.getElementById('only-close');
  if (onlyClose) {
    const table = onlyClose.closest('section').querySelector('table.issues');
    const count = onlyClose.parentElement.querySelector('.close-count');
    const recount = () => {
      count.textContent = String(table.querySelectorAll('tbody tr[data-close]:not([hidden])').length);
    };
    // Applied at load too: a browser that restores form state (a reload
    // in Firefox, a page from the back-forward cache) may show the box
    // checked before any change event.
    const apply = () => table.classList.toggle('close-only', onlyClose.checked);
    onlyClose.addEventListener('change', apply);
    apply();
    afterFilter.push(recount);
  }

  // "End points": the repeated-code tab shows only the families of one
  // kind of end point, and only the pieces with one; the counts of that
  // kind replace those of all the code, here and on the overview. The
  // tab's count is the pieces both filters leave, out of the kind's.
  const pickClass = document.getElementById('repeat-class');
  if (pickClass) {
    const section = pickClass.closest('section');
    const entries = [...section.querySelectorAll('.entry[data-topics]')];
    const rows = [...section.querySelectorAll('tr[data-class]')];
    const totals = [...document.querySelectorAll('[data-class-totals]')];
    const recount = () => {
      const of = entries.filter((e) => !e.classList.contains('off-class'));
      const n = of.filter((e) => !e.hidden).length;
      for (const c of counted) {
        const link = c.closest('a');
        const where = link && link.closest('nav') ? document.getElementById(link.hash.slice(1)) : c.closest('section');
        if (where !== section) continue;
        c.textContent = state.topic && !c.closest('nav') ? n + ' of ' + of.length : String(n);
      }
    };
    // Applied at load too, for a browser that restores the choice.
    const apply = () => {
      const chosen = pickClass.value;
      for (const tr of rows) tr.classList.toggle('off-class', chosen !== '' && tr.dataset.class !== chosen);
      for (const e of entries) e.classList.toggle('off-class', !e.querySelector('tr[data-class]:not(.off-class)'));
      for (const t of totals) t.classList.toggle('off-class', t.dataset.classTotals !== chosen);
      recount();
    };
    pickClass.addEventListener('change', apply);
    apply();
    afterFilter.push(recount);
  }

  // Tabs and topic links keep the chosen PR, and links to another view
  // keep the topic, which following their href alone would drop.
  document.addEventListener('click', (ev) => {
    if (ev.defaultPrevented || ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
    const a = ev.target.closest('a');
    if (!a) {
      if (!ev.target.closest('details.more')) nav.querySelector('details.more').open = false;
      return;
    }
    if (a.classList.contains('term')) return;
    const hash = a.getAttribute('href') || '';
    if (a.dataset.topic) {
      ev.preventDefault();
      state.tab = 'review';
      setTopic(a.dataset.topic, false);
      showTab('review');
    } else if (a.closest('nav.tabs')) {
      ev.preventDefault();
      nav.querySelector('details.more').open = false;
      showTab(a.hash.slice(1));
    } else if (/^#pr-\d+$/.test(hash) && pr(hash.slice(4))) {
      // The same link twice wouldn't change the hash, so the row is shown
      // here.
      ev.preventDefault();
      goToRow(Number(hash.slice(4)));
    } else if (hash.startsWith('#tab=')) {
      ev.preventDefault();
      const params = new URLSearchParams(hash.slice(1));
      if (!params.has('topic') && state.topic) params.set('topic', state.topic);
      location.hash = params.toString().replace(/%2F/g, '/');
    }
  });

  // How to read the page: folded, and once a reader has seen it, hidden
  // behind the help button. That is remembered in the browser if it can
  // be; the page works the same without.

  const help = document.getElementById('help');
  const SEEN = 'contribution-impact-ranking.help-seen';
  function remembered() {
    try {
      return window.localStorage.getItem(SEEN) === '1';
    } catch (e) {
      return false;
    }
  }
  function remember() {
    help.classList.add('seen');
    try {
      window.localStorage.setItem(SEEN, '1');
    } catch (e) {
      // Not remembered: the help shows again on the next visit.
    }
  }
  function toggleHelp(open = !help.open) {
    help.open = open;
    if (open) {
      remember();
      reveal(help);
    }
  }
  if (help) {
    if (remembered()) help.classList.add('seen');
    help.querySelector('summary').append(h('button', {
      type: 'button', class: 'x', title: 'Don\'t show this again', 'aria-label': 'Don\'t show this again',
      onclick: (e) => { e.preventDefault(); help.open = false; remember(); },
    }, '\u00d7'));
    help.querySelector('.help-body').append(h('p', {}, h('button', {
      type: 'button', class: 'link', onclick: () => { help.open = false; remember(); window.scrollTo(0, 0); },
    }, 'Close')));
    help.addEventListener('toggle', () => { if (help.open) remember(); });
  }

  // A term's short definition, from the help, on hover, focus or tap.

  const tip = document.getElementById('tip');
  let tipFor = null;
  function showTip(a) {
    const dt = document.getElementById(a.hash.slice(1));
    const dd = dt && dt.nextElementSibling;
    const text = dd && dd.querySelector('.short');
    if (!tip || !text) return;
    tipFor = a;
    tip.replaceChildren(h('b', {}, dt.textContent), ' ', text.textContent);
    tip.hidden = false;
    const r = a.getBoundingClientRect();
    const width = Math.min(320, window.innerWidth - 16);
    tip.style.width = width + 'px';
    tip.style.left = Math.max(8, Math.min(r.left, window.innerWidth - width - 8)) + window.scrollX + 'px';
    const below = r.bottom + 6 + tip.offsetHeight < window.innerHeight;
    tip.style.top = (below ? r.bottom + 6 : r.top - 6 - tip.offsetHeight) + window.scrollY + 'px';
  }
  function hideTip() {
    if (tip) tip.hidden = true;
    tipFor = null;
  }
  document.addEventListener('mouseover', (e) => {
    const a = e.target.closest('a.term');
    if (a && a !== tipFor) showTip(a);
    else if (!a && tipFor) hideTip();
  });
  document.addEventListener('focusin', (e) => {
    const a = e.target.closest('a.term');
    if (a) showTip(a);
    else if (tipFor) hideTip();
  });
  document.addEventListener('click', (e) => {
    const a = e.target.closest('a.term');
    if (a) {
      // On a touch screen a tap shows the definition; the help has the rest.
      e.preventDefault();
      showTip(a);
    } else if (tipFor) {
      hideTip();
    }
  }, true);
  window.addEventListener('scroll', () => { if (tipFor) hideTip(); }, { passive: true });

  // 1. The work graph: groups of connected work, each laid out in layers
  // from left to right, bases first and issues last.

  const W = 176, H = 40, GX = 76, GY = 18, PAD = 12, GAP = 24;

  function revealGraph(n) {
    const id = 'pr-' + n;
    G().groups.forEach((g, i) => {
      const node = g.nodes.find((x) => x.id === id);
      if (!node) return;
      if (i >= G().shown) state.allGroups = true;
      if (node.fold) state.open.add(node.fold);
    });
  }

  function layout(group) {
    const closed = new Set(group.folds.filter((f) => !state.open.has(f.id)).map((f) => f.id));
    const rep = {};
    const byId = {};
    for (const n of group.nodes) {
      byId[n.id] = n;
      rep[n.id] = n.fold && closed.has(n.fold) ? n.fold : n.id;
    }
    const nodes = new Map();
    for (const n of group.nodes) {
      if (rep[n.id] === n.id) {
        nodes.set(n.id, { id: n.id, kind: n.issue ? 'issue' : 'pr', number: n.number, cluster: n.cluster });
      }
    }
    for (const f of group.folds) {
      if (!closed.has(f.id)) continue;
      const clusters = new Set(f.hides.map((id) => byId[id].cluster));
      const cluster = clusters.size === 1 ? [...clusters][0] : null;
      nodes.set(f.id, { id: f.id, kind: 'fold', fold: f, cluster: cluster });
    }

    // Edges between the nodes shown, with each hidden node replaced by the
    // fold that hides it.
    const edges = [];
    const seen = new Set();
    const labels = {};
    for (const e of group.edges) {
      const a = rep[e.from], b = rep[e.to];
      if (a === b || seen.has(a + ' ' + b)) continue;
      seen.add(a + ' ' + b);
      edges.push({ from: a, to: b, kind: e.kind });
      if (e.label && nodes.get(b).kind === 'pr' && !(b in labels)) labels[b] = e.label;
    }

    // Layers: a node's layer is the length of the longest path to it from
    // a node with no base. The loop stops after as many passes as there are
    // nodes, in case bad data contains a cycle.
    const layer = new Map([...nodes.keys()].map((id) => [id, 0]));
    const flowing = edges.filter((e) => nodes.get(e.to).kind !== 'issue');
    for (let pass = 0; pass < nodes.size; pass++) {
      let moved = false;
      for (const e of flowing) {
        const l = layer.get(e.from) + 1;
        if (l > layer.get(e.to) && l < nodes.size) {
          layer.set(e.to, l);
          moved = true;
        }
      }
      if (!moved) break;
    }
    const linked = (id) => edges.some((e) => e.from === id || e.to === id);
    for (const [id, n] of nodes) {
      if (n.kind !== 'fold' || n.cluster == null || linked(id)) continue;
      const mates = [...nodes.values()].filter((m) => m !== n && m.cluster === n.cluster);
      if (mates.length) layer.set(id, Math.min(...mates.map((m) => layer.get(m.id))));
    }
    let last = -1;
    for (const [id, n] of nodes) if (n.kind !== 'issue') last = Math.max(last, layer.get(id));
    for (const [id, n] of nodes) if (n.kind === 'issue') layer.set(id, last + 1);

    // A long edge passes through a slot in each layer between its ends, so
    // it is routed around the nodes in those layers.
    const segments = [];
    let dummies = 0;
    for (const e of edges) {
      e.chain = [e.from];
      for (let l = layer.get(e.from) + 1; l < layer.get(e.to); l++) {
        const id = 'through-' + dummies++;
        nodes.set(id, { id: id, kind: 'through', cluster: null, number: 0 });
        layer.set(id, l);
        e.chain.push(id);
      }
      e.chain.push(e.to);
      for (let i = 1; i < e.chain.length; i++) segments.push([e.chain[i - 1], e.chain[i]]);
    }

    // Order within each layer: by the mean position of each node's
    // neighbors, keeping a cluster's members together.
    const columns = [];
    for (const [id, l] of layer) (columns[l] = columns[l] || []).push(id);
    for (let i = 0; i < columns.length; i++) columns[i] = columns[i] || [];
    const key = (id) => {
      const n = nodes.get(id);
      return [n.cluster == null ? 1e9 : n.cluster, { pr: 0, issue: 0, fold: 1, through: 2 }[n.kind], n.number];
    };
    const cmp = (a, b) => {
      const x = key(a), y = key(b);
      for (let i = 0; i < x.length; i++) if (x[i] !== y[i]) return x[i] - y[i];
      return 0;
    };
    const together = (col) => {
      const out = [];
      const done = new Set();
      for (const id of col) {
        const c = nodes.get(id).cluster;
        if (c == null) out.push(id);
        else if (!done.has(c)) {
          done.add(c);
          for (const m of col) if (nodes.get(m).cluster === c) out.push(m);
        }
      }
      col.splice(0, col.length, ...out);
    };
    const pos = new Map();
    for (const col of columns) {
      col.sort(cmp);
      together(col);
      col.forEach((id, i) => pos.set(id, i));
    }
    const neighbors = (id) => segments
      .filter(([a, b]) => a === id || b === id)
      .map(([a, b]) => (a === id ? b : a))
      .filter((m) => layer.get(m) !== layer.get(id));
    for (let sweep = 0; sweep < 4; sweep++) {
      const order = sweep % 2 === 0 ? columns.slice(1) : columns.slice(0, -1).reverse();
      for (const col of order) {
        const bary = new Map(col.map((id) => {
          const ns = neighbors(id);
          return [id, ns.length ? ns.reduce((a, m) => a + pos.get(m), 0) / ns.length : pos.get(id)];
        }));
        col.sort((a, b) => bary.get(a) - bary.get(b) || cmp(a, b));
        together(col);
        col.forEach((id, i) => pos.set(id, i));
      }
    }

    // Columns are centered vertically on the tallest one; an edge's slot is
    // short.
    const size = (id) => (nodes.get(id).kind === 'through' ? 6 : H);
    const heights = columns.map((col) => col.reduce((a, id) => a + size(id) + GY, -GY));
    const tall = Math.max(...heights);
    const at = new Map();
    columns.forEach((col, l) => {
      let y = PAD + (tall - heights[l]) / 2;
      for (const id of col) {
        at.set(id, { x: PAD + l * (W + GX), y: y });
        y += size(id) + GY;
      }
    });
    return {
      nodes, edges, labels, at, layer,
      w: 2 * PAD + columns.length * (W + GX) - GX,
      h: 2 * PAD + tall,
    };
  }

  function graphView() {
    const graph = G();
    const groups = state.allGroups ? graph.groups : graph.groups.slice(0, graph.shown);
    const laid = groups.map(layout);
    const width = Math.max(640, document.getElementById('app-graph').clientWidth - 8);
    let x = 0, y = 0, rowH = 0, right = 0;
    const placed = [];
    for (const g of laid) {
      if (x > 0 && x + g.w > width) {
        x = 0;
        y += rowH + GAP;
        rowH = 0;
      }
      placed.push({ g, x, y });
      x += g.w + GAP;
      right = Math.max(right, x - GAP);
      rowH = Math.max(rowH, g.h);
    }
    const extras = [];
    const hidden = graph.groups.slice(groups.length);
    if (hidden.length) {
      const prs = hidden.reduce((a, g) => a + g.prs, 0);
      extras.push({
        label: '... ' + plural(hidden.length, 'more group') + ' of connected work, ' + plural(prs, 'PR'),
        act: () => { state.allGroups = true; render(); },
      });
    }
    if (graph.independent) {
      // The node opens the review order at the first lane that contains one
      // of them.
      const linked = new Set(graph.groups.flatMap((g) => g.nodes.filter((n) => !n.issue).map((n) => n.number)));
      const lane = LANES.find((l) => Object.keys(V.prs).some((n) => V.prs[n].lane === l && inTopic(n) && !linked.has(Number(n))));
      extras.push({
        label: '... ' + plural(graph.independent, 'independent PR') + ', in the review order',
        act: () => { state.lane = lane; showTab('review'); },
      });
    }
    if (!placed.length && !extras.length) return h('p', { class: 'note' }, 'Nothing to show.');
    const EW = 330;
    const extraY = placed.length ? y + rowH + GAP : 0;
    const height = extras.length ? extraY + H : y + rowH;
    const total = Math.max(right, extras.length * (EW + GAP) - GAP);

    const svg = s('svg', {
      class: 'graph', width: total, height: height, viewBox: '0 0 ' + total + ' ' + height,
      role: 'group', 'aria-label': 'Work graph',
    }, s('defs', {}, s('marker', {
      id: 'arrow', viewBox: '0 0 10 10', refX: 10, refY: 5, markerWidth: 7, markerHeight: 7,
      orient: 'auto-start-reverse',
    }, s('path', { d: 'M0,0 L10,5 L0,10 z', class: 'arrowhead' }))));
    for (const { g, x, y } of placed) svg.append(s('g', { transform: 'translate(' + x + ',' + y + ')' }, drawGroup(g)));
    extras.forEach((e, i) => {
      const node = s('g', { class: 'node fold', transform: 'translate(' + i * (EW + GAP) + ',' + extraY + ')' },
        s('rect', { class: 'box', width: EW, height: H, rx: 5 }),
        s('text', { x: EW / 2, y: H / 2 + 4, 'text-anchor': 'middle' }, e.label));
      svg.append(clickable(node, e.label, e.act));
    });

    const anyOpen = state.open.size > 0 || state.allGroups;
    return [
      h('p', { class: 'note' },
        'A solid arrow is labeled with the commits the pull request adds to its base; a dashed arrow means the pull request inherits the issue\'s votes. ',
        anyOpen ? h('button', {
          type: 'button', class: 'link',
          onclick: () => { state.open.clear(); state.allGroups = false; render(); },
        }, 'Fold all') : null),
      h('div', { class: 'scrollbox', 'data-scroll': 'graph' }, svg),
    ];
  }

  function drawGroup(L) {
    const parts = [s('rect', { class: 'group', x: 0, y: 0, width: L.w, height: L.h, rx: 8 })];
    // A box around a cluster's members in each layer, since one box around
    // a cluster spanning several layers would enclose other nodes too.
    const boxes = new Map();
    for (const [id, n] of L.nodes) {
      if (n.cluster == null) continue;
      const p = L.at.get(id);
      const key = n.cluster + ' ' + L.layer.get(id);
      const b = boxes.get(key) || { cluster: n.cluster, x0: p.x, y0: Infinity, y1: -Infinity };
      b.y0 = Math.min(b.y0, p.y);
      b.y1 = Math.max(b.y1, p.y + H);
      boxes.set(key, b);
    }
    for (const b of boxes.values()) {
      parts.push(s('rect', {
        class: 'cluster', x: b.x0 - 6, y: b.y0 - 6, width: W + 12, height: b.y1 - b.y0 + 12, rx: 7,
      }, s('title', {}, 'Cluster ' + (b.cluster + 1) + ': duplicate work')));
    }
    for (const e of L.edges) {
      const points = e.chain.map((id) => L.at.get(id));
      const a = points[0], b = points[points.length - 1];
      let x = a.x + W, y = a.y + H / 2;
      let d = 'M' + x + ',' + y;
      const curve = (x2, y2) => {
        const mx = (x + x2) / 2;
        d += ' C' + mx + ',' + y + ' ' + mx + ',' + y2 + ' ' + x2 + ',' + y2;
        x = x2;
        y = y2;
      };
      if (b.x > x) {
        for (const p of points.slice(1, -1)) {
          curve(p.x, p.y + 3);
          d += ' L' + (p.x + W) + ',' + y;
          x = p.x + W;
        }
        curve(b.x - 1, b.y + H / 2);
      } else {
        // An edge into the same layer or an earlier one (from a cycle)
        // loops below.
        d += ' C' + (x + 50) + ',' + (y + 70) + ' ' + (b.x - 50) + ',' + (b.y + H / 2 + 70) + ' ' + (b.x - 1) + ',' + (b.y + H / 2);
      }
      parts.push(s('path', { class: 'edge ' + e.kind, d: d, 'marker-end': 'url(#arrow)' }));
    }
    for (const id in L.labels) {
      const p = L.at.get(id);
      parts.push(s('text', { class: 'edge-label', x: p.x - 8, y: p.y - 3, 'text-anchor': 'end' }, L.labels[id]));
    }
    for (const [id, n] of L.nodes) if (n.kind !== 'through') parts.push(drawNode(n, L.at.get(id)));
    return parts;
  }

  function drawNode(n, p) {
    const selected = n.kind === 'pr' && n.number === state.pr;
    const g = s('g', { class: 'node ' + n.kind + (selected ? ' selected' : ''), transform: 'translate(' + p.x + ',' + p.y + ')' });
    g.append(s('rect', { class: 'box', width: W, height: H, rx: n.kind === 'issue' ? H / 2 : 5 }));
    if (n.kind === 'pr') {
      const d = pr(n.number);
      add(g, [
        s('rect', { class: 'badge ' + d.tier, x: 6, y: 5, width: 16, height: 16, rx: 3 }),
        s('text', { class: 'badge-letter', x: 14, y: 17, 'text-anchor': 'middle' }, letter(d.tier)),
        s('text', { class: 'strong', x: 28, y: 17 }, '#' + n.number + (d.draft ? ' draft' : '')),
        d.votes ? s('text', { class: 'votes', x: W - 6, y: 17, 'text-anchor': 'end' }, plural(d.votes, 'vote')) : null,
        s('text', { class: 'muted', x: 6, y: 33 }, short(lines(d.lines) + ', ' + types(d), 28)),
      ]);
      const label = '#' + n.number + ': ' + d.title + '. ' + d.tier + ' risk, ' + plural(d.votes, 'vote') + ', ' + lines(d.lines);
      return clickable(g, label, () => select(n.number));
    }
    if (n.kind === 'issue') {
      const d = V.issues[n.number];
      add(g, [
        s('text', { class: 'strong', x: 14, y: 17 }, 'Issue #' + n.number),
        s('text', { class: 'votes', x: W - 14, y: 17, 'text-anchor': 'end' }, plural(d.votes, 'vote')),
        s('text', { class: 'muted', x: 14, y: 33 }, short(issueLine(n.number, d), 26)),
      ]);
      const label = 'Issue #' + n.number + ': ' + d.title + '. ' + plural(d.votes, 'vote');
      return clickable(g, label, () => { location.hash = 'issue-' + n.number; });
    }
    g.append(s('text', { x: W / 2, y: H / 2 + 4, 'text-anchor': 'middle' }, short(n.fold.label, 28)));
    return clickable(g, n.fold.label + ': expand', () => { state.open.add(n.fold.id); render(); });
  }

  // 2. Overlap: a Venn diagram for two or three PRs, an UpSet plot for
  // more.

  function overlapName(o) {
    if (o.id.startsWith('cluster-')) return 'Cluster ' + o.id.slice(8) + ': ' + numbered(o.members);
    const cluster = V.overlaps.find((c) => c.id.startsWith('cluster-') && o.members.every((m) => c.members.includes(m)));
    return and(o.members.map((n) => '#' + n)) + (cluster ? ', in cluster ' + cluster.id.slice(8) : '');
  }
  function regionName(o, r) {
    const ns = r.members.map((i) => '#' + o.members[i]);
    if (ns.length === 1) return 'Only ' + ns[0];
    if (ns.length === o.members.length && ns.length > 2) return 'All ' + ns.length;
    return and(ns);
  }
  function chooseRegion(key) {
    state.region = state.region === key ? null : key;
    render();
  }

  function overlapView() {
    const all = V.overlaps.filter((o) => o.members.some(inTopic));
    if (!all.length) return h('p', { class: 'note' }, state.topic ? 'No duplicates in this topic.' : 'No duplicate clusters.');
    const mine = state.pr ? all.filter((o) => o.members.includes(state.pr)) : [];
    const o = all.find((x) => x.id === state.overlap) || mine[0] || all[0];
    const option = (x) => h('option', { value: x.id, selected: x.id === o.id }, overlapName(x));
    const others = all.filter((x) => !mine.includes(x));
    const picker = h('select', { onchange: (e) => { state.overlap = e.target.value; state.region = null; render(); } },
      mine.length ? h('optgroup', { label: 'With #' + state.pr }, mine.map(option)) : null,
      h('optgroup', { label: mine.length ? 'Others' : 'Clusters and the duplicate pairs in them' }, others.map(option)));
    const members = o.members.map((n, i) => {
      const d = pr(n);
      return h('li', { class: o.circles.length ? 'set-key set-' + i : '' },
        h('button', { type: 'button', class: 'link', onclick: () => select(n) }, '#' + n), ' ',
        d ? d.title : '', h('small', { class: 'inline' }, ' ' + lines(o.lines[i]) + ' changed'));
    });
    const fixes = o.fixes.length
      ? h('p', { class: 'note' }, (o.members.length === 2 ? 'Both fix ' : 'All fix ') + numbered(o.fixes) + '.')
      : null;
    return [
      h('label', { class: 'pick' }, 'Show ', picker),
      h('ul', { class: 'members' }, members),
      fixes,
      h('div', { class: 'scrollbox', 'data-scroll': 'overlap' }, o.circles.length ? venn(o) : upset(o)),
      regionList(o),
    ];
  }

  function venn(o) {
    const c = o.circles;
    const maxX = Math.max(...c.map((q) => q.x + q.r));
    const maxY = Math.max(...c.map((q) => q.y + q.r));
    const M = 56;
    const k = Math.min(420 / maxX, 280 / maxY);
    const C = c.map((q) => ({ x: M + q.x * k, y: M / 2 + q.y * k, r: q.r * k }));
    const width = 2 * M + maxX * k, height = M + maxY * k;
    const svg = s('svg', {
      class: 'venn', width: width, height: height, viewBox: '0 0 ' + width + ' ' + height,
      role: 'img', 'aria-label': 'Venn diagram of ' + numbered(o.members) + '; the list below has every region',
    });
    C.forEach((q, i) => svg.append(s('circle', { class: 'set set-' + i, cx: q.x, cy: q.y, r: q.r })));
    // Each circle's label, placed outward from the center of all the
    // circles.
    const cx = C.reduce((a, q) => a + q.x, 0) / C.length, cy = C.reduce((a, q) => a + q.y, 0) / C.length;
    C.forEach((q, i) => {
      let dx = q.x - cx, dy = q.y - cy;
      const len = Math.hypot(dx, dy) || 1;
      [dx, dy] = len > 1 ? [dx / len, dy / len] : [0, -1];
      const anchor = dx > 0.3 ? 'start' : dx < -0.3 ? 'end' : 'middle';
      svg.append(s('text', {
        class: 'strong', x: q.x + dx * (q.r + 6), y: Math.max(12, Math.min(height - 4, q.y + dy * (q.r + 6) + 4)), 'text-anchor': anchor,
      }, '#' + o.members[i]));
    });
    // A label in each region, at the grid point farthest from any circle's
    // edge.
    const keyAt = (x, y) => C.map((q, i) => ((x - q.x) ** 2 + (y - q.y) ** 2 <= q.r ** 2 ? i : -1)).filter((i) => i >= 0).join(',');
    const best = {};
    for (let gx = 0; gx <= 100; gx++) {
      for (let gy = 0; gy <= 70; gy++) {
        const x = M + (maxX * k * gx) / 100, y = M / 2 + (maxY * k * gy) / 70;
        const key = keyAt(x, y);
        if (!key) continue;
        const margin = Math.min(...C.map((q) => Math.abs(Math.hypot(x - q.x, y - q.y) - q.r)));
        if (!best[key] || margin > best[key].m) best[key] = { x: x, y: y, m: margin };
      }
    }
    for (const r of o.regions) {
      const key = r.members.join(',');
      const b = best[key];
      if (!b) continue;
      const label = regionName(o, r) + ': ' + plural(r.files.length, 'file');
      svg.append(clickable(s('text', {
        class: 'region' + (state.region === key ? ' chosen' : ''), x: b.x, y: b.y + 4, 'text-anchor': 'middle',
      }, plural(r.files.length, 'file')), label, () => chooseRegion(key)));
    }
    return svg;
  }

  function upset(o) {
    const regions = state.upset.has(o.id) ? o.regions : o.regions.slice(0, o.shown);
    const n = o.members.length;
    const LW = 150, CW = 32, RH = 24, TB = 110;
    const most = Math.max(...regions.map((r) => r.files.length));
    const files = o.members.map((_, i) => o.regions.filter((r) => r.members.includes(i)).reduce((a, r) => a + r.files.length, 0));
    const width = LW + regions.length * CW + 8, height = TB + n * RH + 8;
    const svg = s('svg', {
      class: 'upset', width: width, height: height, viewBox: '0 0 ' + width + ' ' + height,
      role: 'img', 'aria-label': 'UpSet plot of ' + numbered(o.members) + '; the list below has every intersection',
    });
    o.members.forEach((m, i) => {
      const y = TB + i * RH;
      if (i % 2 === 0) svg.append(s('rect', { class: 'row-bg', x: 0, y: y, width: width, height: RH }));
      svg.append(s('text', { x: LW - 10, y: y + RH / 2 + 4, 'text-anchor': 'end' },
        s('tspan', { class: 'strong' }, '#' + m), s('tspan', { class: 'muted' }, '  ' + plural(files[i], 'file'))));
    });
    regions.forEach((r, j) => {
      const x = LW + j * CW + CW / 2;
      const key = r.members.join(',');
      const bh = ((TB - 30) * r.files.length) / most;
      const column = s('g', {},
        s('rect', { class: 'hit', x: x - CW / 2, y: 0, width: CW, height: height }),
        s('rect', { class: 'bar' + (state.region === key ? ' chosen' : ''), x: x - 9, y: TB - 8 - bh, width: 18, height: bh }),
        s('text', { class: 'muted', x: x, y: TB - 12 - bh, 'text-anchor': 'middle' }, r.files.length));
      const on = r.members.map((i) => TB + i * RH + RH / 2);
      if (on.length > 1) column.append(s('line', { class: 'dot-line', x1: x, x2: x, y1: Math.min(...on), y2: Math.max(...on) }));
      for (let i = 0; i < n; i++) {
        column.append(s('circle', { class: 'dot' + (r.members.includes(i) ? ' on' : ''), cx: x, cy: TB + i * RH + RH / 2, r: 6 }));
      }
      svg.append(clickable(column, regionName(o, r) + ': ' + plural(r.files.length, 'file'), () => chooseRegion(key)));
    });
    const parts = [svg];
    if (o.folded && !state.upset.has(o.id)) {
      parts.push(h('p', {}, h('button', {
        type: 'button', class: 'fold', onclick: () => { state.upset.add(o.id); render(); },
      }, o.folded)));
    }
    return parts;
  }

  // Every region as a list, the text equivalent of the diagrams.
  function regionList(o) {
    const all = o.circles.length || state.upset.has(o.id) ? o.regions : o.regions.slice(0, o.shown);
    return h('ul', { class: 'regions' }, all.map((r) => {
      const key = r.members.join(',');
      const chosen = state.region === key;
      const word = r.members.length > 1 ? ' in common' : '';
      const item = h('li', { class: chosen ? 'chosen' : '' }, h('button', {
        type: 'button', class: 'link', 'aria-expanded': String(chosen), onclick: () => chooseRegion(key),
      }, regionName(o, r) + ': ' + plural(r.files.length, 'file') + ', ' + lines(r.lines) + word));
      if (chosen) {
        item.append(h('ul', {}, r.files.map((f) => h('li', {},
          h('code', {}, f.path), ' ',
          h('small', { class: 'inline' }, r.members.map((m, i) => '#' + o.members[m] + ' ' + f.lines[i]).join(', ') + ' lines')))));
        item.append(h('p', { class: 'note' }, 'Diffs: ', r.members.map((m, i) => [
          i ? ', ' : '', h('a', { href: pr(o.members[m]).url + '/files' }, '#' + o.members[m]),
        ])));
      }
      return item;
    }));
  }

  // 3. The stack tree: every PR once, by lane in review order, under the PR
  // it is stacked on.

  function findPath(node, n) {
    for (let i = 0; i < node.children.length; i++) {
      const child = node.children[i];
      if (child.number === n) return [i];
      const path = findPath(child, n);
      if (path) return [i].concat(path);
    }
    return null;
  }
  function revealTree(n) {
    for (const root of T()) {
      const path = findPath(root, n);
      if (!path) continue;
      let node = root, key = 'lane-' + root.lane;
      for (const i of path) {
        if (i >= node.shown) state.tree.add(key);
        node = node.children[i];
        key = 'pr-' + node.number;
      }
      return;
    }
  }

  function treeView() {
    const box = h('div', { class: 'scrollbox tree-box', 'data-scroll': 'tree' });
    for (const root of T()) {
      const all = V.lanes[root.lane];
      box.append(h('h3', {}, capital(root.lane) + ' lane: ' + (state.topic ? L()[root.lane] + ' of ' + all : all)));
      box.append(h('ul', { class: 'tree', role: 'tree', 'aria-label': root.lane + ' lane' }, treeChildren(root, 'lane-' + root.lane)));
    }
    return [h('p', { class: 'note' }, 'Each fold shows what it contains; click one to expand it.'), box];
  }
  function treeChildren(node, key) {
    const open = state.tree.has(key);
    const kids = open ? node.children : node.children.slice(0, node.shown);
    const items = kids.map(treeRow);
    if (!open && node.folded) {
      items.push(h('li', { role: 'none' }, h('button', {
        type: 'button', class: 'fold', onclick: () => { state.tree.add(key); render(); },
      }, node.folded)));
    }
    return items;
  }
  function treeRow(node) {
    const n = node.number, d = pr(n);
    const meta = [d.lane + ' ' + d.rank];
    if (d.votes) meta.push(plural(d.votes, 'vote'));
    if (node.also_on.length) meta.push('also on ' + numbered(node.also_on));
    if (d.draft) meta.push('draft');
    for (const reason of d.waiting || []) if (reason !== 'draft') meta.push(reason);
    const li = h('li', { role: 'treeitem', 'aria-selected': String(n === state.pr) },
      h('button', { type: 'button', class: 'row' + (n === state.pr ? ' selected' : ''), onclick: () => select(n) },
        badge(d.tier), h('span', { class: 'strong' }, '#' + n), h('span', headlineAttrs(d, { class: 'title' }), headline(d)),
        d.fixes.map((i) => h('span', { class: 'tag' }, 'fixes #' + i)),
        h('span', { class: 'meta' }, meta.join(', '))));
    if (node.children.length) li.append(h('ul', { role: 'group' }, treeChildren(node, 'pr-' + n)));
    return li;
  }

  // 4. The reach map: the code as a tree of crates, directories and end
  // points, with a PR's end points marked and the rest folded.

  function leaves(node) {
    return node.path ? [node] : node.children.flatMap(leaves);
  }
  function kindOf(list) {
    const kinds = new Set(list.map((l) => l.kind));
    return kinds.size === 1 ? [...kinds][0] : 'end points';
  }
  // The revision's code tree, plus the end points the PR touches that
  // aren't in it, already placed by src/views.rs.
  function codeTree(d) {
    const roots = JSON.parse(JSON.stringify(V.code));
    for (const { top, dir, leaf } of d ? d.unlisted : []) {
      let crate = roots.find((r) => !r.path && r.name === top);
      if (!crate) roots.push(crate = { name: top, path: null, kind: null, children: [] });
      let parent = crate;
      if (dir) {
        parent = crate.children.find((c) => !c.path && c.name === dir);
        if (!parent) crate.children.push(parent = { name: dir, path: null, kind: null, children: [] });
      }
      if (!parent.children.some((c) => c.path === leaf.path)) parent.children.push(leaf);
    }
    return roots;
  }

  function reachView() {
    const d = state.pr ? pr(state.pr) : null;
    const added = new Map(), edited = new Map(), reached = new Map();
    if (d) {
      for (const kind in d.reach) {
        for (const p of d.reach[kind].added) added.set(p, kind);
        for (const p of d.reach[kind].edited) edited.set(p, kind);
      }
      // Each reached end point, with the chain of items from the one the
      // PR edits to the one in the end point.
      for (const [e, way] of d.radius || []) reached.set(V.endpoints[e], way.map((i) => V.items[i]));
    }
    const mark = (path) => (added.has(path) ? '+' : edited.has(path) ? '~' : reached.has(path) ? '>' : '');
    const parts = [];
    if (!d) {
      parts.push(h('p', { class: 'note' }, 'Choose a pull request in any tab, or find one above, to mark the end points it adds (+) and edits (~), and those that use its code (>).'));
    } else {
      // The same words and count as its row.
      const r = row(state.pr);
      let text = '#' + state.pr + ' ' + (r.reach || 'adds and edits no end point, and none use its code') +
        (r.reach ? ': ' + r.radius + ' of ' + R.of + ' ' + R.noun + ' in all' : '') + '.';
      if (d.shared) text += ' It changes ' + plural(d.shared, 'shared file') + ' outside any end point.';
      parts.push(h('p', { class: 'summary-line' }, text));
      if (reached.size) {
        parts.push(h('p', { class: 'note' }, h('button', {
          type: 'button', class: 'link', 'aria-expanded': String(state.chains),
          onclick: () => { state.chains = !state.chains; render(); },
        }, state.chains ? 'Hide how each is reached' : 'Show how each is reached'),
        ' \u00b7 untouched parts of the code are folded.'));
      }
    }
    // `Attention::forward uses Tensor::matmul, which uses Shape::elem_count`,
    // with each item's file in its tooltip.
    const verb = 'uses';
    const used = (items) => {
      const out = [];
      items.slice().reverse().forEach(([file, item], i) => {
        if (i) out.push(i === 1 ? ' ' + verb + ' ' : ', which ' + verb + ' ');
        out.push(h('code', { title: file }, item));
      });
      return out;
    };
    const untouched = d ? 'untouched ' : '';
    function draw(node, key) {
      if (node.path) {
        const m = mark(node.path);
        const how = m === '+' ? ', added' : m === '~' ? ', edited' : m === '>' ? (state.chains ? ', reached: ' : ', reached') : '';
        const by = m === '>' && state.chains ? used(reached.get(node.path)) : [];
        return h('li', { class: m ? 'marked' : '' }, h('span', { class: 'mark' }, m), ' ', node.name,
          h('small', { class: 'inline' }, ' ' + node.kind + how, ...by));
      }
      const all = leaves(node);
      const marked = all.filter((l) => mark(l.path));
      const open = state.code.has(key);
      const expand = () => { state.code.add(key); render(); };
      if (!marked.length && !open) {
        return h('li', {}, h('span', { class: 'dir' }, node.name), ' ',
          h('button', { type: 'button', class: 'fold', onclick: expand }, '... ' + all.length + ' ' + untouched + kindOf(all)));
      }
      const kids = [];
      const rest = [];
      for (const child of node.children) {
        if (child.path && !open && !mark(child.path)) rest.push(child);
        else kids.push(draw(child, key + '/' + child.name));
      }
      if (rest.length) {
        kids.push(h('li', {}, h('button', { type: 'button', class: 'fold', onclick: expand }, '... ' + rest.length + ' ' + untouched + kindOf(rest))));
      }
      return h('li', {}, h('span', { class: 'dir' }, node.name),
        h('small', { class: 'inline' }, ' ' + kindOf(all) + ' ' + marked.length + '/' + all.length), h('ul', {}, kids));
    }
    const tree = codeTree(d);
    parts.push(h('div', { class: 'scrollbox', 'data-scroll': 'reach' },
      h('ul', { class: 'tree code' }, tree.map((c) => draw(c, c.name)))));
    if (state.code.size) {
      parts.push(h('p', {}, h('button', { type: 'button', class: 'link', onclick: () => { state.code.clear(); render(); } }, 'Fold all')));
    }
    return parts;
  }

  // 5. Merge together: a plan's diagram, for the first few PRs of a lane
  // or a topic: the set to merge, in order, on the left and the rest on the
  // right, each sized by its score, with edges for how they relate. Every
  // plan's card is already in the page; this draws the diagram in it.

  const ROW = 40, DOT = 16, COLUMN = 320, MIDDLE = 240;

  function why(w) {
    switch (w.kind) {
      case 'draft': return 'a draft';
      case 'waiting': return 'waiting (' + w.reasons.join(', ') + ')';
      case 'other-branch': return 'merges into ' + w.branch;
      case 'conflicts-with-rev': return 'conflicts with the revision';
      case 'same-work': return 'the same work as #' + w.with;
      case 'conflicts': return 'conflicts with #' + w.with;
      case 'stacked-on': return 'stacked on #' + w.base + ', not merged';
      case 'together': return 'conflicts once merged together';
      default: return 'head not fetched';
    }
  }

  // An edge's tooltip: how the two pull requests relate, in words.
  function relation(e) {
    const a = '#' + e.from, b = '#' + e.to;
    switch (e.kind) {
      case 'conflicts': return a + ' conflicts with ' + b;
      case 'duplicates': return a + ' and ' + b + ' look like the same work';
      case 'change-same-items': return a + ' and ' + b + ' change the same items';
      case 'stacked-on': return a + ' is stacked on ' + b;
      default: return a + ' ' + e.kind.replace(/-/g, ' ') + ' ' + b;
    }
  }

  function planDiagram(plan) {
    const parts = [];
    if (!plan.considered.length) {
      parts.push(h('p', { class: 'note' }, 'No pull requests to plan.'));
      return parts;
    }
    const out = plan.left_out.map((l) => l.number);
    const rows = Math.max(plan.merge.length, out.length, 1);
    const left = COLUMN, right = COLUMN + MIDDLE;
    const width = right + COLUMN, height = 34 + rows * ROW;
    const top = Math.max(0, ...plan.considered.map((n) => pr(n) ? pr(n).score : 0)) || 1;
    const radius = (n) => 4 + (DOT - 4) * Math.sqrt(Math.max(pr(n) ? pr(n).score : 0, 0) / top);
    const at = {};
    plan.merge.forEach((n, i) => { at[n] = { x: left, y: 40 + i * ROW, side: 'merge' }; });
    out.forEach((n, i) => { at[n] = { x: right, y: 40 + i * ROW, side: 'out' }; });
    const chosen = state.pr && at[state.pr] ? state.pr : null;
    const svg = s('svg', {
      class: 'together', width: width, height: height, viewBox: '0 0 ' + width + ' ' + height,
      role: 'group', 'aria-label': 'Which pull requests to merge together',
    }, s('defs', {}, s('marker', {
      id: 'stack-arrow', viewBox: '0 0 10 10', refX: 10, refY: 5, markerWidth: 7, markerHeight: 7,
      orient: 'auto-start-reverse',
    }, s('path', { d: 'M0,0 L10,5 L0,10 z', class: 'stack-head' }))),
      s('text', { class: 'strong', x: left - DOT - 8, y: 16, 'text-anchor': 'end' }, 'Merge, in this order: ' + plan.merge.length),
      s('text', { class: 'strong', x: right + DOT + 8, y: 16 }, 'Left out: ' + out.length));
    // Edges go first, under the nodes. A stack's arrow runs from the base
    // to the PR stacked on it; edges within a column bow toward the middle,
    // and a pair's edges are spread apart. Changing the same items doesn't
    // stop a merge, and such pairs can be many, so those edges are drawn
    // only for the chosen PR.
    let unshown = 0;
    // A pair's key, the same in either direction. In the data, a stack's
    // edge runs from the stacked PR to its base, and any other edge from
    // the lower number.
    const pair = (e) => Math.min(e.from, e.to) + '-' + Math.max(e.from, e.to);
    const pairs = {};
    for (const e of plan.edges) (pairs[pair(e)] = pairs[pair(e)] || []).push(e);
    for (const e of plan.edges) {
      if (e.kind === 'change-same-items' && e.from !== chosen && e.to !== chosen) {
        unshown++;
        continue;
      }
      const all = pairs[pair(e)];
      const spread = (all.indexOf(e) - (all.length - 1) / 2) * 12;
      const [from, to] = e.kind === 'stacked-on' ? [at[e.to], at[e.from]] : [at[e.from], at[e.to]];
      if (!from || !to) continue;
      const rf = radius(e.kind === 'stacked-on' ? e.to : e.from), rt = radius(e.kind === 'stacked-on' ? e.from : e.to);
      let d;
      if (from.side !== to.side) {
        const x1 = from.x + (from.side === 'merge' ? rf : -rf), x2 = to.x + (to.side === 'merge' ? rt : -rt);
        const mid = (x1 + x2) / 2;
        d = 'M' + x1 + ',' + from.y + ' C' + mid + ',' + (from.y + spread) + ' ' + mid + ',' + (to.y + spread) + ' ' + x2 + ',' + to.y;
      } else {
        const sign = from.side === 'merge' ? 1 : -1;
        const bow = sign * (Math.min(MIDDLE / 2 - 20, 24 + Math.abs(to.y - from.y) / 3) + spread);
        const x1 = from.x + sign * rf, x2 = to.x + sign * rt;
        d = 'M' + x1 + ',' + from.y + ' C' + (x1 + bow) + ',' + from.y + ' ' + (x2 + bow) + ',' + to.y + ' ' + x2 + ',' + to.y;
      }
      const faint = chosen && e.from !== chosen && e.to !== chosen;
      svg.append(s('path', {
        class: 'tedge ' + e.kind + (faint ? ' faint' : ''), d: d,
        'marker-end': e.kind === 'stacked-on' ? 'url(#stack-arrow)' : null,
      }, s('title', {}, relation(e))));
    }
    const reasons = Object.fromEntries(plan.left_out.map((l) => [l.number, why(l.why)]));
    for (const n of plan.considered) {
      const p = at[n], d = pr(n);
      if (!p || !d) continue;
      const merge = p.side === 'merge';
      const x = merge ? -DOT - 8 : DOT + 8, anchor = merge ? 'end' : 'start';
      const place = merge ? (plan.merge.indexOf(n) + 1) + '. ' : '';
      const g = s('g', { class: 'tnode ' + p.side + (n === state.pr ? ' selected' : ''), transform: 'translate(' + p.x + ',' + p.y + ')' },
        s('circle', { class: 'dot', r: radius(n) }),
        s('text', { class: 'strong', x: x, y: -2, 'text-anchor': anchor }, place + '#' + n + ' ' + short(headline(d), 38)),
        s('text', { class: 'muted', x: x, y: 13, 'text-anchor': anchor },
          merge ? d.lane + ' lane, place ' + d.rank + ', score ' + d.score.toFixed(1) : reasons[n]));
      const label = place + '#' + n + ': ' + d.title + '. Score ' + d.score + (merge ? '' : '; left out: ' + reasons[n]);
      svg.append(clickable(g, label, () => select(n)));
    }
    parts.push(h('div', { class: 'scrollbox', 'data-scroll': 'together' }, svg));
    const sample = (kind) => s('svg', { class: 'sample', width: 28, height: 10, 'aria-hidden': 'true' },
      s('path', { class: 'tedge ' + kind, d: 'M1,5 L27,5' }));
    parts.push(h('p', { class: 'note legend' }, 'A node is as large as its score. ',
      sample('conflicts'), ' conflict, ', sample('duplicates'), ' the same work, ',
      sample('change-same-items'), ' change the same items',
      unshown ? ' (' + plural(unshown, 'pair') + ', drawn for the chosen pull request)' : '', ', ',
      sample('stacked-on'), ' stacked on. ',
      plan.rebase.length ? plural(plan.rebase.length, 'other open pull request') + ' will need a rebase.' : 'No other open pull request will need a rebase.'));
    return parts;
  }

  // The zoom. One value, state.z, from 0 to 4, shared by every list on
  // the page: at 0 an item is its tag, a few words; at 1 its line, where
  // the page opens; at 2 its gist (and, for a pull request, why it is
  // where it is; for an issue, its notes); at 3 its summary; at 4 its
  // facts too. The way from one level to the next is a fixed run of
  // steps, and each step ends in a state an item can stop in. From one
  // written rung to the next there is a step for each edit, front to
  // back, where an edit is a run of words between two the texts share:
  // the lower text's words there leave and the upper's arrive. The parts
  // that come with the gist (the why line, the notes) follow its edits as
  // steps of their own. From the summary to the facts there is a step for
  // each fact, top to bottom: the title as written, then each term of the
  // facts list with what it says. Between two levels an item with n steps
  // stands t x n steps along, and plays its steps in turn: an arriving
  // word opens its room, so the words around it move apart, then fades
  // in; a leaving word does the same backwards; the text reflows as they
  // do, so the box lengthens with it. z can stop anywhere between the
  // levels, and when it stops, each item rounds to a whole step, so it
  // shows one of its states and never a word half there. Which words are
  // shared is decided in Rust (the anchors of a Ladder in src/views.rs).
  // Nothing is generated here. Everything a morph needs to measure is
  // measured once as it starts, so its frames only write. Rows outside
  // the viewport are left alone while z moves and set when it stops.

  // The levels: the written rungs by their index, then the facts.
  const TAG = 0, LINE = 1, GIST = 2, SUMMARY = 3, FACTS = 4;
  const Z_MIN = TAG, Z_MAX = FACTS, Z_HOME = LINE;
  const LEVELS = [[TAG, 'Tags', 'A few words per item'], [LINE, 'Lines', 'One line per item'], [GIST, 'Gists', 'A sentence per item'],
    [SUMMARY, 'Summaries', 'A few sentences per item'], [FACTS, 'Facts', 'Every item open']];
  const ZOOMED = ['overview', 'review', 'issues', 'unclaimed'];
  // The lists that take the gesture. Elsewhere, Ctrl + wheel and a pinch
  // still magnify the page as the browser does.
  const LISTS = 'table.rows, table.issues, table.fixes, .todo-list';
  const motionless = window.matchMedia ? matchMedia('(prefers-reduced-motion: reduce)') : null;
  const still = () => !!(motionless && motionless.matches);
  const main = document.querySelector('main');
  const wordsOf = (text) => text.split(/\s+/).filter(Boolean);
  const clampZ = (z) => Math.min(Z_MAX, Math.max(Z_MIN, z));
  const clamp01 = (t) => Math.min(1, Math.max(0, t));
  const level = () => Math.round(state.z);
  // The level after z in the direction dir, from a stop between levels
  // too.
  const nextLevel = (z, dir) => clampZ(dir > 0 ? Math.floor(z + 0.001) + 1 : Math.ceil(z - 0.001) - 1);
  // What the , and . keys move z by.
  const QUARTER = 0.25;
  // Whether z is moving: a gesture lasts or an animation runs.
  let moving = false;

  // A rung's ladder: a pull request's from its data, an issue's from the
  // issue ladders. Without one the title stands at every level, and only
  // reflows from one clipped line to its wrapped lines.
  function ladderOf(el) {
    if (el.dataset.pr) return pr(el.dataset.pr).ladder || null;
    if (el.dataset.issue) return V.issue_ladders[el.dataset.issue] || null;
    return null;
  }
  // What the zoom keeps of a rung element: its written rungs (without a
  // ladder, its text for each), each rung's anchors into the next, the
  // pairs of rungs as they are first needed (see pairOf), and its title as
  // written; while it morphs between two rungs, the lower's index, a box
  // for each word, each box's full width, and how many edits along it
  // stands.
  const known = new WeakMap();
  function rungOf(el) {
    let m = known.get(el);
    if (m) return m;
    const ladder = ladderOf(el);
    const rungs = ladder ? ladder.rungs : [TAG, LINE, GIST, SUMMARY].map(() => el.textContent);
    // A title marked as standing in for an unwritten line is itself the
    // title as written; its tooltip is the reason, not a title.
    const title = el.dataset.unwritten ? rungs[LINE] : el.title || rungs[LINE];
    m = { rungs, anchors: ladder ? ladder.anchors : null, pairs: [], title, flight: null };
    known.set(el, m);
    return m;
  }
  // Rung k and the next as one merged run of words, and how many edits
  // lead from the one to the other.
  function pairOf(m, k) {
    if (!m.pairs[k]) {
      const lower = m.rungs[k], upper = m.rungs[k + 1];
      const anchors = m.anchors ? m.anchors[k] : wordsOf(lower).map((w, i) => [i, i]);
      const words = merged(lower, upper, anchors);
      m.pairs[k] = { lower, upper, words, edits: editsOf(words) };
    }
    return m.pairs[k];
  }
  // Numbers the edits in a merged run of words, front to back, as `edit`
  // on each word that leaves or arrives: the words between two kept ones
  // are one edit, split after each arriving word that ends a clause or a
  // sentence, since each rung grows out of the one before a clause at a
  // time. A kept word the two texts write differently (a comma after it)
  // changes with the edit that follows it, or with the last. Returns how
  // many edits there are; texts that differ only in such a word have one.
  function editsOf(words) {
    let n = 0;
    words.forEach((w, k) => {
      if (w.kind === 'keep') return;
      const before = words[k - 1];
      if (!before || before.kind === 'keep' || (before.kind === 'add' && CLAUSE.test(before.text))) n++;
      w.edit = n - 1;
    });
    let after = null;
    for (let k = words.length - 1; k >= 0; k--) {
      const w = words[k];
      if (w.kind !== 'keep') after = w.edit;
      else if (w.upper !== w.text) w.edit = after != null ? after : Math.max(n - 1, 0);
    }
    if (n === 0 && words.some((w) => w.kind === 'keep' && w.upper !== w.text)) n = 1;
    return n;
  }
  const CLAUSE = /[,;:.?!]$/;
  // The text a pair shows k edits along: the lower rung at 0, the upper
  // at the last. Stopped after a clause, it doesn't end on the clause's
  // comma.
  function stageText(p, k) {
    return p.words
      .filter((w) => w.kind === 'keep' || (w.kind === 'add') === (w.edit < k))
      .map((w) => (w.kind === 'keep' && w.upper !== w.text && w.edit < k ? w.upper : w.text))
      .join(' ')
      .replace(/[,;:]$/, '');
  }
  // The two texts as one run of words: a word the anchors pair is kept,
  // one only the lower text has is dropped, and one only the upper has is
  // added. Anchors pair words in order, as a longest common subsequence
  // does, and leave out words with no letters or digits (a > sign); in a
  // gap between two anchors, the same word in both texts is kept too, so
  // it doesn't shrink in one place while it grows in another. Otherwise
  // the dropped words of a gap come before the added.
  function merged(lower, upper, anchors) {
    const a = wordsOf(lower), b = wordsOf(upper);
    const words = [];
    let i = 0, j = 0;
    const gap = (x, y) => {
      while (i < x || j < y) {
        const at = b.indexOf(a[i], j);
        if (i < x && at >= 0 && at < y) {
          while (j < at) words.push({ kind: 'add', text: b[j++] });
          words.push({ kind: 'keep', text: a[i++], upper: b[j++] });
        } else if (i < x) {
          words.push({ kind: 'drop', text: a[i++] });
        } else {
          words.push({ kind: 'add', text: b[j++] });
        }
      }
    };
    for (const [x, y] of [...anchors, [a.length, b.length]]) {
      if (x < i || y < j) continue;
      gap(x, y);
      if (x < a.length) words.push({ kind: 'keep', text: a[i++], upper: b[j++] });
    }
    return words;
  }
  // A rung about to morph from rung k to the next: a box per word, each
  // holding the space after it, so a word that opens or closes takes its
  // space along. Past the line, the block wraps from the start, so its
  // lines can grow. Writes only; the boxes' widths are read with the other
  // rungs' (see applyZoom).
  function startFlight(el, m, k) {
    const { words } = pairOf(m, k);
    const last = words.length - 1;
    const boxes = words.map((w, i) => h('span', { class: 'z-word' }, w.text + (i < last ? '\u00a0' : '')));
    el.replaceChildren(...boxes);
    el.parentElement.classList.toggle('z-wrap', k >= LINE);
    m.flight = { pair: k, boxes, widths: null, s: 0 };
  }
  // One frame of a rung's morph, s edits along, played one edit at a
  // time. An arriving word first opens its room, unseen, so the kept words
  // around it move apart to their places, then fades in; a leaving word
  // does the same backwards. A kept word the two texts write differently
  // changes halfway through its edit.
  function morph(m) {
    const { pair, boxes, widths, s } = m.flight;
    const { words } = m.pairs[pair];
    const last = words.length - 1;
    words.forEach((w, k) => {
      const box = boxes[k];
      if (w.kind === 'keep') {
        if (w.upper !== w.text) box.textContent = (s < w.edit + 0.5 ? w.text : w.upper) + (k < last ? '\u00a0' : '');
        return;
      }
      const done = clamp01(s - w.edit);
      const f = w.kind === 'add' ? done : 1 - done;
      const room = clamp01(f / 0.6);
      const seen = clamp01((f - 0.4) / 0.6);
      box.style.maxWidth = (widths[k] * (1 - Math.pow(1 - room, 2))).toFixed(1) + 'px';
      box.style.opacity = seen.toFixed(3);
    });
  }
  // A rung at rest between rung k and the next, s edits along; past the
  // line, its block wraps.
  function settleRung(el, m, k, s, wrap) {
    const p = pairOf(m, k);
    const text = s <= 0 ? p.lower : s >= p.edits ? p.upper : stageText(p, s);
    if (m.flight || el.textContent !== text) el.textContent = text;
    m.flight = null;
    el.parentElement.classList.toggle('z-wrap', wrap);
  }

  // The parts around a rung that come and go with the levels: hidden at
  // 0, their full size at 1, and between, clipped to a fraction of their
  // natural height, which applyZoom reads before any frame writes.
  let naturals = new WeakMap();
  window.addEventListener('resize', () => { naturals = new WeakMap(); });
  function grow(el, t) {
    if (!el) return;
    if (t <= 0) {
      el.classList.add('z-hidden');
      el.classList.remove('z-grow');
      el.style.height = '';
      el.style.opacity = '';
      return;
    }
    el.classList.remove('z-hidden');
    if (t >= 1) {
      el.classList.remove('z-grow');
      el.style.height = '';
      el.style.opacity = '';
      return;
    }
    el.classList.add('z-grow');
    const height = naturals.get(el);
    el.style.height = height == null ? '' : (height * t).toFixed(1) + 'px';
    el.style.opacity = String(t);
  }
  // The title as written, under an issue whose line stands in for it.
  function titled(box, m, t) {
    if (m.title === m.rungs[LINE]) return null;
    let el = box.querySelector(':scope > small.z-titled');
    if (!el) {
      if (t <= 0) return null;
      el = h('small', { class: 'z-titled' }, 'Title as written: ' + m.title);
      box.append(el);
    }
    return el;
  }
  // A pull request's details: present when its row is open or the zoom
  // asks for them. Returns the steps the zoom shows them in, each a list
  // of elements: a block, or one fact of the facts list, its term and
  // what it says; none for an open row, which shows them all.
  function facts(tr, n, t) {
    const next = tr.nextElementSibling;
    let detail = next && next.classList.contains('detail') ? next : null;
    const open = state.expanded.has(n);
    if (!open && t <= 0) {
      if (detail) detail.remove();
      markOpen(tr, false);
      return [];
    }
    if (!detail) {
      detail = detailEl(n);
      tr.after(detail);
    }
    markOpen(tr, true);
    const steps = [];
    for (const block of detail.querySelector('.z-facts').children) {
      if (block.tagName !== 'DL') steps.push([block]);
      else for (const el of block.children) {
        if (el.tagName === 'DT' || !steps.length) steps.push([el]);
        else steps[steps.length - 1].push(el);
      }
    }
    if (!open) return steps;
    for (const el of steps.flat()) grow(el, 1);
    return [];
  }
  function markOpen(tr, open) {
    tr.classList.toggle('open', open);
    tr.querySelector('.expand').setAttribute('aria-expanded', String(open));
  }
  // The parts around rung `el` that come with its gist and those that
  // come with its facts, each in the order they come, at t of the way
  // from the summary to the facts. Creates the parts that come into being
  // (the details, the title as written) but sets no sizes.
  function extras(el, m, t) {
    const box = el.parentElement;
    const tr = el.closest('tr.row');
    let parts = [[], []];
    if (tr) {
      parts = [[tr.querySelector('.why')], facts(tr, Number(tr.dataset.n), t)];
    } else if (box.matches('td.issue')) {
      parts = [[box.querySelector(':scope > small:not(.z-titled)')], [titled(box, m, t)]];
    } else if (box.matches('p')) {
      parts = [[], [titled(box, m, t)]];
    } else {
      const li = el.closest('.todo-list li');
      if (li) parts = [[li.querySelector(':scope > small')], []];
    }
    return parts.map((list) => list.filter(Boolean));
  }

  // The current tab's rungs, found once per draw, and during a gesture,
  // those on screen.
  let rungList = null;
  let inView = null;
  function tabRungs() {
    if (!rungList) rungList = [...document.getElementById(state.tab).querySelectorAll('.rung')];
    return rungList;
  }
  // Sets every rung in view to z, or when z stops every rung of the tab,
  // in three passes so the page is laid out once: what changes shape,
  // then what must be measured, then sizes.
  function applyZoom(z) {
    // A tab the zoom doesn't reach shows its lines as written.
    if (!ZOOMED.includes(state.tab)) return;
    z = clampZ(z);
    const list = tabRungs();
    const resting = !moving || still();
    if (!resting && !inView) {
      inView = new Set(list.filter((el) => {
        const r = el.parentElement.getBoundingClientRect();
        return r.height > 0 && r.bottom > -300 && r.top < innerHeight + 300;
      }));
    }
    // The written rungs z is between: k and the next, the summary from 3
    // on, and how far.
    const k = Math.min(Math.floor(z), GIST);
    const t = clamp01(z - k), tFacts = clamp01(z - SUMMARY);
    // How many of its n steps an item has taken: at rest, a whole number.
    const along = (t, n) => (resting ? Math.round(t * n) : t * n);
    const rungs = resting ? list : list.filter((el) => inView.has(el));
    const parts = [];
    for (const el of rungs) {
      const m = rungOf(el);
      const p = pairOf(m, k);
      const [withGist, withFacts] = extras(el, m, tFacts);
      const s = along(t, p.edits + (k === LINE ? withGist.length : 0));
      if (!resting && s > 0 && s < p.edits) {
        if (!m.flight || m.flight.pair !== k) startFlight(el, m, k);
        m.flight.s = s;
      } else {
        settleRung(el, m, k, Math.min(s, p.edits), k > LINE || (k === LINE && s > 0));
      }
      // The tag is a chip, which fades as the line grows out of it.
      const chip = k === TAG ? 1 - clamp01(p.edits ? s : t) : 0;
      el.classList.toggle('z-tag', chip > 0);
      if (chip > 0) el.style.setProperty('--chip', chip.toFixed(3));
      else el.style.removeProperty('--chip');
      withGist.forEach((part, i) => parts.push([part, k < LINE ? 0 : k > LINE ? 1 : clamp01(s - p.edits - i)]));
      const sFacts = along(tFacts, withFacts.length);
      const tr = el.closest('tr.row');
      // Stopped before the first fact, a row's details go.
      if (resting && sFacts === 0 && tr) facts(tr, Number(tr.dataset.n), 0);
      else withFacts.forEach((step, i) => {
        for (const part of [].concat(step)) parts.push([part, clamp01(sFacts - i)]);
      });
    }
    const measured = parts.filter(([el, t]) => el && t > 0 && t < 1 && !naturals.has(el));
    for (const [el] of measured) {
      el.classList.remove('z-hidden', 'z-grow');
      el.style.height = '';
    }
    // A part under a filtered-out row measures 0; it is measured again once
    // it shows.
    for (const [el] of measured) {
      const height = el.offsetHeight;
      if (height > 0) naturals.set(el, height);
    }
    for (const el of rungs) {
      const m = known.get(el);
      if (m.flight && !m.flight.widths) m.flight.widths = m.flight.boxes.map((b) => b.getBoundingClientRect().width);
    }
    for (const el of rungs) {
      const m = known.get(el);
      if (m.flight) morph(m);
    }
    for (const [el, t] of parts) grow(el, t);
    main.dataset.z = String(Math.round(z));
  }

  // Input. Ctrl + wheel (a trackpad pinch arrives as one), a two-finger
  // pinch on touch, the keys and the Zoom box in the bar all move z; the
  // hash keeps it, between levels too. - and = go to the next level, , and
  // . a quarter of one, and Esc stops a running zoom where it is. The row
  // under the pointer, or the first on screen, keeps its place while the
  // list grows or shrinks around it.
  let anchorRow = null, anchorTop = 0;
  // `heading` is the level a running animation ends on.
  let timer = null, anim = null, velocity = 0, heading = null;
  function anchor(x, y) {
    if (anchorRow) return;
    const at = x != null && document.elementFromPoint(x, y);
    let row = at && at.closest('tr, li, p');
    if (!row) row = tabRungs().map((el) => el.closest('tr, li, p')).find((r) => r && r.getBoundingClientRect().bottom > 60) || null;
    anchorRow = row;
    anchorTop = row ? row.getBoundingClientRect().top : 0;
  }
  function keepAnchor() {
    if (!anchorRow || !anchorRow.isConnected) return;
    const now = anchorRow.getBoundingClientRect().top;
    if (Math.abs(now - anchorTop) > 0.5) window.scrollBy(0, now - anchorTop);
  }
  function zoomTo(z, x, y) {
    if (anim) cancelAnimationFrame(anim);
    anim = null;
    heading = null;
    anchor(x, y);
    velocity = z - state.z;
    state.z = clampZ(z);
    moving = true;
    applyZoom(state.z);
    keepAnchor();
    clearTimeout(timer);
    timer = setTimeout(settle, 120);
  }
  // On release z stops where it is, or goes on to the next level in the
  // gesture's direction when it was still moving.
  function settle() {
    if (Math.abs(velocity) > 0.05) animateTo(nextLevel(state.z, velocity));
    else stop();
  }
  // z stops: every rung of the tab is set, each item at a whole step.
  function stop() {
    if (anim) cancelAnimationFrame(anim);
    clearTimeout(timer);
    anim = null;
    heading = null;
    moving = false;
    state.z = clampZ(Math.round(state.z * 100) / 100);
    applyZoom(state.z);
    keepAnchor();
    anchorRow = null;
    inView = null;
    velocity = 0;
    writeHash();
    drawZoom();
  }
  function animateTo(target) {
    const from = state.z, dz = target - from, t0 = performance.now();
    const span = still() ? 0 : 1500 * Math.max(0.4, Math.min(1, Math.abs(dz)));
    if (anim) cancelAnimationFrame(anim);
    clearTimeout(timer);
    heading = target;
    moving = true;
    // Moving at once and slowing into place, so a step answers straight
    // away and the growth still reads as one motion.
    const ease = (k) => 1 - Math.pow(1 - k, 2);
    // A frame's time can come before t0, when the frame began before the
    // animation was asked for.
    const step = (now) => {
      const k = span ? clamp01((now - t0) / span) : 1;
      if (k >= 1) {
        state.z = target;
        stop();
        return;
      }
      state.z = from + dz * ease(k);
      applyZoom(state.z);
      keepAnchor();
      anim = requestAnimationFrame(step);
    };
    anim = requestAnimationFrame(step);
  }
  function setZoom(z) {
    if (!ZOOMED.includes(state.tab)) return;
    anchor();
    animateTo(clampZ(z));
  }
  const zoomer = h('select', {
    id: 'zoom', 'aria-label': 'Zoom', title: 'Zoom: pinch, Ctrl + scroll, or the - and = keys',
    onchange: (e) => setZoom(Number(e.target.value)),
  }, LEVELS.map(([z, name, what]) => h('option', { value: z, title: what }, name)));
  function drawZoom() {
    zoomer.hidden = !ZOOMED.includes(state.tab);
    zoomer.value = String(level());
  }
  main.addEventListener('wheel', (e) => {
    if (!e.ctrlKey || !ZOOMED.includes(state.tab) || !e.target.closest(LISTS)) return;
    e.preventDefault();
    const dy = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaMode === 2 ? e.deltaY * 400 : e.deltaY;
    // A mouse wheel's notch is one large step: it moves one level, grown
    // like a key's, and a notch during the growth moves on from where it
    // is headed. A trackpad sends small steps, which z follows directly.
    if (Math.abs(dy) >= 40) {
      anchor(e.clientX, e.clientY);
      const from = anim && heading != null ? heading : state.z;
      animateTo(nextLevel(from, dy < 0 ? 1 : -1));
      return;
    }
    zoomTo(state.z - dy / 100, e.clientX, e.clientY);
  }, { passive: false });
  let pinch = null;
  const spread = (ts) => Math.hypot(ts[0].clientX - ts[1].clientX, ts[0].clientY - ts[1].clientY);
  main.addEventListener('touchstart', (e) => {
    if (e.touches.length === 2 && ZOOMED.includes(state.tab) && e.target.closest(LISTS)) {
      pinch = { spread: spread(e.touches), z: state.z };
      anchor((e.touches[0].clientX + e.touches[1].clientX) / 2, (e.touches[0].clientY + e.touches[1].clientY) / 2);
    }
  }, { passive: true });
  main.addEventListener('touchmove', (e) => {
    if (!pinch || e.touches.length !== 2) return;
    e.preventDefault();
    zoomTo(pinch.z + Math.log2(spread(e.touches) / pinch.spread));
  }, { passive: false });
  main.addEventListener('touchend', () => {
    if (!pinch) return;
    pinch = null;
    clearTimeout(timer);
    settle();
  });
  document.addEventListener('keydown', (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.target.closest('input, select, textarea, [contenteditable]')) return;
    const from = anim && heading != null ? heading : state.z;
    if (e.key === '-' || e.key === '_') setZoom(nextLevel(from, -1));
    else if (e.key === '=' || e.key === '+') setZoom(nextLevel(from, 1));
    else if (e.key === ',' || e.key === '<') setZoom(from - QUARTER);
    else if (e.key === '.' || e.key === '>') setZoom(from + QUARTER);
    else if (e.key === 'Escape' && anim && ZOOMED.includes(state.tab)) stop();
    else return;
    e.preventDefault();
  });

  window.addEventListener('hashchange', readHash);
  let resized = null;
  window.addEventListener('resize', () => {
    clearTimeout(resized);
    resized = setTimeout(() => { if (state.tab === 'graph') render(); }, 150);
  });
  readHash();
})();
