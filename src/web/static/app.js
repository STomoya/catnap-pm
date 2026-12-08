// catnap: small vanilla helpers. Served from 'self' under a strict CSP: no inline handlers, no eval.
(() => {
  'use strict';

  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const csrf = () => document.body.dataset.csrf || '';

  function typing(e) {
    const t = e.target;
    return t.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName);
  }

  function flash(message, kind = 'err') {
    const box = $('#flash');
    if (!box) return;
    box.replaceChildren();
    const div = document.createElement('div');
    div.className = `msg ${kind}`;
    div.textContent = message;
    box.append(div);
  }

  // Errors htmx does not swap (403, 5xx, network) still tell the person something happened.
  document.addEventListener('htmx:responseError', (e) => {
    const status = e.detail.xhr ? e.detail.xhr.status : 0;
    if (status === 401) return;
    flash(status === 403 ? 'Your session token is stale. Reload the page.' : `Request failed (${status}). Nothing was saved.`);
  });
  document.addEventListener('htmx:sendError', () => flash('The server could not be reached. Nothing was saved.'));
  document.addEventListener('htmx:beforeRequest', () => { const b = $('#flash'); if (b) b.replaceChildren(); });

  // Project switcher submits on change.
  document.addEventListener('change', (e) => {
    const form = e.target.closest('form[data-autosubmit]');
    if (form) form.submit();
  });

  // Copy buttons on code blocks (spec 5.13): Clipboard API, falling back to execCommand outside secure contexts.
  async function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return;
    }
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.className = 'sr';
    document.body.append(ta);
    ta.select();
    document.execCommand('copy');
    ta.remove();
  }
  window.catnapCopy = copyText;

  document.addEventListener('click', async (e) => {
    const btn = e.target.closest('[data-copy]');
    if (!btn) return;
    const target = btn.dataset.copyTarget ? $(btn.dataset.copyTarget) : btn.parentElement.querySelector('code');
    if (!target) return;
    try {
      await copyText(target.value !== undefined ? target.value : target.textContent);
      btn.classList.add('ok');
      setTimeout(() => btn.classList.remove('ok'), 800);
    } catch (_) {
      flash('Copy failed.');
    }
  });

  // List cursor: j/k move, Enter opens.
  function cursorRows() {
    const list = $('[data-cursor-list]');
    return list ? $$('tbody tr', list) : [];
  }
  function moveCursor(step) {
    const rows = cursorRows();
    if (!rows.length) return false;
    let i = rows.findIndex((r) => r.classList.contains('cur'));
    rows.forEach((r) => r.classList.remove('cur'));
    i = i < 0 ? 0 : Math.max(0, Math.min(rows.length - 1, i + step));
    rows[i].classList.add('cur');
    rows[i].scrollIntoView({ block: 'nearest' });
    return true;
  }
  function openCursor() {
    const row = $('[data-cursor-list] tr.cur');
    const link = row && row.querySelector('a.key');
    if (link) { window.location.href = link.href; return true; }
    return false;
  }

  // View-specific key handlers register here (board, editors).
  const handlers = [];
  window.catnapKeys = (fn) => handlers.push(fn);

  // Board: HTML5 drag and drop, and H/L to move the focused card one column.
  function moveCard(card, drop, beforeEl) {
    let prev = beforeEl ? beforeEl.previousElementSibling : drop.lastElementChild;
    if (prev === card) prev = card.previousElementSibling;
    const after = prev && prev !== card && prev.classList.contains('card') ? prev.dataset.task : '';
    const before = beforeEl && beforeEl !== card ? beforeEl.dataset.task : '';
    htmx.ajax('POST', `/ui/tasks/${encodeURIComponent(card.dataset.task)}/move`, {
      target: '#board',
      swap: 'outerHTML',
      values: { revision: card.dataset.rev, status: drop.dataset.status, after, before },
    }).then(() => {
      const again = document.querySelector(`.card[data-task="${CSS.escape(card.dataset.task)}"]`);
      if (again) again.focus();
    });
  }

  function cardAfter(drop, y) {
    return $$('.card:not(.dragging)', drop).find((c) => {
      const r = c.getBoundingClientRect();
      return y < r.top + r.height / 2;
    }) || null;
  }

  document.addEventListener('dragstart', (e) => {
    const card = e.target.closest && e.target.closest('.card');
    if (!card) return;
    card.classList.add('dragging');
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', card.dataset.task);
  });
  document.addEventListener('dragend', (e) => {
    const card = e.target.closest && e.target.closest('.card');
    if (card) card.classList.remove('dragging');
    $$('.drop.over').forEach((d) => d.classList.remove('over'));
  });
  document.addEventListener('dragover', (e) => {
    const drop = e.target.closest && e.target.closest('.drop');
    if (!drop || !$('.card.dragging')) return;
    e.preventDefault();
    $$('.drop.over').forEach((d) => d !== drop && d.classList.remove('over'));
    drop.classList.add('over');
  });
  document.addEventListener('drop', (e) => {
    const drop = e.target.closest && e.target.closest('.drop');
    const card = $('.card.dragging');
    if (!drop || !card) return;
    e.preventDefault();
    drop.classList.remove('over');
    moveCard(card, drop, cardAfter(drop, e.clientY));
  });

  window.catnapKeys((e) => {
    const card = document.activeElement && document.activeElement.closest && document.activeElement.closest('.card');
    if (!card) return false;
    if (e.key === 'Enter') { const a = card.querySelector('a.key'); if (a) a.click(); return true; }
    if (e.key !== 'H' && e.key !== 'L') return false;
    const drops = $$('#board .drop');
    const i = drops.indexOf(card.closest('.drop'));
    const target = drops[i + (e.key === 'L' ? 1 : -1)];
    if (!target) return true;
    moveCard(card, target, target.querySelector('.card'));
    return true;
  });

  // Load a local text file into an editor (docs and notes); nothing is uploaded until Save.
  document.addEventListener('change', (e) => {
    const input = e.target.closest('input[type=file][data-file-into]');
    if (!input || !input.files.length) return;
    const target = $(input.dataset.fileInto);
    input.files[0].text().then((text) => {
      if (text.includes('\u0000')) { flash('That file is binary; only text can be stored.'); return; }
      target.value = text;
      const path = $('#d-path');
      if (path && !path.value && !path.readOnly) path.value = input.files[0].name;
    });
  });

  // Notes and Clipboard save as JSON so line breaks are stored exactly as typed (spec 5.13).
  async function sendJson(method, url, payload) {
    const res = await fetch(url, {
      method,
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf() },
      body: JSON.stringify(payload),
    });
    let data = null;
    try { data = await res.json(); } catch (_) { data = null; }
    return { res, data };
  }

  function askSecret(patterns) {
    const dlg = $('#secret-dialog');
    if (!dlg) return Promise.resolve(false);
    $('[data-patterns]', dlg).textContent = patterns.join(', ');
    dlg.returnValue = 'cancel';
    dlg.showModal();
    return new Promise((resolve) => dlg.addEventListener('close', () => resolve(dlg.returnValue === 'confirm'), { once: true }));
  }

  async function saveJson(method, url, payload) {
    let { res, data } = await sendJson(method, url, payload);
    if (res.status === 422 && data && data.error === 'secret_suspected') {
      if (!(await askSecret(data.patterns || []))) return null;
      ({ res, data } = await sendJson(method, url, { ...payload, confirm_secret: true }));
    }
    if (res.ok) return data;
    if (res.status === 409) flash('This changed elsewhere. Nothing was saved. Your text is still here; copy it, then reload to see the current version.');
    else flash((data && data.message) || `Save failed (${res.status}). Nothing was saved.`);
    return null;
  }

  document.addEventListener('submit', async (e) => {
    const form = e.target;
    if (form.matches('[data-note-form]')) {
      e.preventDefault();
      const id = form.dataset.id;
      const payload = {
        title: form.elements.title.value,
        body: form.elements.body.value,
        tags: form.elements.tags.value.split(',').map((t) => t.trim()).filter(Boolean),
        pinned: form.elements.pinned.checked,
      };
      if (id) payload.expected_revision = Number(form.dataset.rev);
      const data = await saveJson(id ? 'PUT' : 'POST', id ? `/ui/notes/${id}` : '/ui/notes', payload);
      if (data) window.location.href = `/notes?id=${data.id}`;
    } else if (form.matches('[data-clip-form]')) {
      e.preventDefault();
      const ta = form.elements.body;
      const data = await saveJson('PUT', '/ui/clipboard', { body: ta.value });
      // Reload: the history list and each Restore form's revision must match the new revision.
      if (data) window.location.reload();
    }
  });

  // Clipboard freshness: on focus, pick up another device's save unless there are unsaved edits here.
  window.addEventListener('focus', async () => {
    const ta = $('#clip-body');
    if (!ta) return;
    try {
      const res = await fetch('/ui/clipboard/rev', { credentials: 'same-origin' });
      if (!res.ok) return;
      const { revision } = await res.json();
      if (String(revision) === ta.dataset.rev) return;
      if (ta.value === ta.defaultValue) window.location.reload();
      else { const n = $('#clip-stale'); if (n) n.hidden = false; }
    } catch (_) { /* offline: keep what is on screen */ }
  });

  // A second submit of a plain form (double click) would post twice: a duplicate comment or task, or a
  // conflict with the person's own save. htmx and JSON forms are excluded; they don't navigate away.
  document.addEventListener('submit', (e) => {
    const form = e.target;
    if (form.matches('[method="dialog"],[hx-post],[hx-put],[hx-patch],[hx-get],[data-note-form],[data-clip-form]')) return;
    if (form.dataset.sent) { e.preventDefault(); return; }
    form.dataset.sent = '1';
  });
  // Back/forward restores the page from cache with the flag set; clear it so the form works again.
  window.addEventListener('pageshow', (e) => {
    if (e.persisted) $$('form[data-sent]').forEach((f) => { delete f.dataset.sent; });
  });

  function help() {
    const keys = $$('.keys span').map((s) => s.textContent.trim()).filter(Boolean);
    flash(`Keys: ${keys.join(' · ')}`, 'ok');
  }

  document.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === 's') {
      const form = $('form[data-save]');
      if (form) { e.preventDefault(); form.requestSubmit(); }
      return;
    }
    if (e.ctrlKey || e.metaKey || e.altKey || typing(e)) return;
    for (const h of handlers) if (h(e)) { e.preventDefault(); return; }
    let done = false;
    switch (e.key) {
      case 'j': done = moveCursor(1); break;
      case 'k': done = moveCursor(-1); break;
      case 'Enter': done = openCursor(); break;
      case 'n': {
        const f = $('[data-new-task]') || $('a[data-key="n"]');
        if (f) { if (f.tagName === 'A') f.click(); else f.focus(); done = true; }
        break;
      }
      case 'f': {
        const f = $('[data-filter]');
        if (f) { f.focus(); done = true; }
        break;
      }
      case '?': help(); done = true; break;
      default: {
        const el = $(`[data-key="${CSS.escape(e.key)}"]`);
        if (el) { if (el.tagName === 'A') el.click(); else el.focus(); done = true; }
      }
    }
    if (done) e.preventDefault();
  });
})();
