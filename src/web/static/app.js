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
        const f = $('[data-new-task]');
        if (f) { f.focus(); done = true; }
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
        if (el && el.tagName === 'A') { el.click(); done = true; }
      }
    }
    if (done) e.preventDefault();
  });
})();
