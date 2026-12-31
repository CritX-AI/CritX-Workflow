// SPDX-License-Identifier: Apache-2.0
// Only the studio API is replaced. The product's controller owns selection and rendering.
(() => {
  'use strict';
  if (new URLSearchParams(location.hash.slice(1)).has('t')) history.replaceState(null, '', location.pathname);
  const {initial, acts, record} = reviewRecording;
  let state = structuredClone(initial);
  const done = new Set();
  let previous = initial;
  const turns = acts.map(({request, set, unset}) => {
    const before = previous, after = {...before, ...set};
    for (const key of unset) delete after[key];
    previous = after;
    return {request, before, after};
  });
  const reply = (value, status = 200) => Response.json(value, {status});
  const refuse = (hint) => reply({error: `Not part of this example. ${hint}`}, 400);
  const same = (a, b) => a === b || JSON.stringify(a) === JSON.stringify(b);
  function matches(req, body) {
    // The studio's Ask again control omits the default selection and empty remark.
    if (body.type === 'ask') body = {selection: initial.settings.defaults, remark: null, ...body};
    return Object.keys(req).length === Object.keys(body).length && Object.keys(req).every(k =>
      k === 'revision' || (k === 'selection' ? ['effort', 'model', 'harness'].every(f => req[k][f] === body[k]?.[f]) : same(req[k], body[k])));
  }
  const steps = document.querySelector('#review-steps');
  const judge = document.querySelector('#judge-step');
  const mark = button => {
    steps.querySelector('[aria-current]')?.removeAttribute('aria-current');
    button.setAttribute('aria-current', 'step');
  };
  // The recorded code and hunks come from the studio. Open its native comparison
  // on arrival; the shortcuts only navigate, never answer or judge for the reader.
  const ready = new MutationObserver(() => {
    const diff = document.querySelector('#blocks .source-diff');
    if (!diff) return;
    ready.disconnect();
    diff.open = true;
    steps.hidden = false;
    mark(steps.firstElementChild);
  });
  ready.observe(document.querySelector('#workspace'), {childList:true, subtree:true});
  for (const step of steps.querySelectorAll('[data-file]')) {
    step.onclick = async () => {
      const selection = acts.find(a => a.request.document === step.dataset.file).request;
      if (!await switchFile(selection.document, selection.target)) return;
      showTab('inspector');
      mark(step);
    };
  }
  judge.onclick = () => {
    showTab('queue');
    units.open = true;
    units.querySelector('summary').focus();
    units.scrollIntoView({block:'nearest'});
    mark(judge);
  };
  const guide = document.querySelector('#guide');
  guide.onclick = () => document.querySelector(state.save_result ? '#record-dialog' : '#guide-dialog').showModal();
  for (const button of document.querySelectorAll('.close-example')) button.onclick = () => button.closest('dialog').close();
  globalThis.reviewStudioTransport = async (path, options) => {
    if (path === '/api/state' && !options) return reply(state);
    if (path !== '/api/action' || options?.method !== 'POST') return refuse('Use the review guide.');
    const body = JSON.parse(options.body);
    // Both files are resident. The live controller also sends its viewport hint.
    delete body.active_document;
    const turn = turns.find(t => matches(t.request, body));
    if (!turn) return refuse('Open the review guide for the recorded selections and judgements.');
    if (done.has(turn)) return refuse('That act has already been replayed.');
    if (state.save_result) return refuse('Reload the page to start another review.');
    if (body.type === 'save' && state.unjudged) return refuse('Judge each item under Finish review first.');
    const {before, after} = turn;
    // Apply just this exchange: a later selection must not import earlier, unplayed acts.
    const next = {...state, revision: state.revision + 1, steps: after.steps, history: [after.history[0], ...state.history],
      events: [after.events[0], ...state.events]};
    for (const field of ['remarks', 'units']) {
      const rows = new Map(state[field].map(r => [r.id, r]));
      for (const row of after[field]) if (!same(row, before[field].find(r => r.id === row.id))) rows.set(row.id, row);
      // Preserve the studio's display order regardless of the order in which acts were played.
      next[field] = previous[field].filter(r => rows.has(r.id)).map(r => rows.get(r.id));
    }
    const origins = new Set([...next.remarks, ...next.units.flatMap(u => u.verdicts)].map(r => r.origin));
    next.origins = previous.origins.filter(o => origins.has(o.id));
    const actors = new Set([...next.origins.map(o => o.actor), next.actor.id]);
    next.actors = previous.actors.filter(a => actors.has(a.id));
    next.unjudged = next.units.filter(u => !u.judged).length;
    next.documents = next.documents.map(doc => ({...doc, unjudged_count:
      next.units.filter(u => u.document === doc.path && !u.judged).length}));
    delete next.answer;
    if (body.type === 'ask') next.answer = after.answer;
    if (body.type === 'save') {
      for (const k of ['dirty', 'saved', 'receipt', 'save_result', 'undo']) next[k] = after[k];
      for (const unit of next.units) {
        const [verdict] = unit.verdicts;
        const row = document.createElement('li');
        row.textContent = `${unit.document} (${unit.side}), ${unit.criterion}: ${verdict.verdict === 'clean' ? 'no findings' : verdict.note}`;
        document.querySelector('#record-units').append(row);
      }
      const count = next.remarks.filter(r => r.turn).length;
      document.querySelector('#record-turns').textContent = `Assistant turns replayed: ${count} of ${acts.filter(a => a.request.type === 'ask').length}.`;
      document.querySelector('#record-dialog pre').textContent = JSON.stringify(record, null, 2);
      guide.textContent = 'Example record';
    }
    state = next;
    done.add(turn);
    return reply(state);
  };
})();
