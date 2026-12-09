// Gantt view: Frappe Gantt fed by /ui/gantt, drags saved through PATCH /ui/gantt/{key}, baselines drawn under the bars.
(() => {
  const root = document.getElementById('gantt');
  if (!root || typeof window.Gantt !== 'function') return;
  const project = root.dataset.project;
  const msg = document.getElementById('gantt-msg');
  const shift = document.getElementById('gantt-shift');
  const csrf = () => document.body.dataset.csrf || '';
  const SVG = 'http://www.w3.org/2000/svg';
  const DAY = 86400000;
  let byKey = new Map();
  let chart = null;

  const say = (text) => { if (msg) msg.textContent = text; };
  const ymd = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
  const local = (s) => { const [y, m, d] = s.split('-').map(Number); return new Date(y, m - 1, d); };

  // Frappe puts `name` into innerHTML; the server sends it already escaped as name_html.
  const toFrappe = (t) => ({ id: t.id, name: t.name_html, start: t.start, end: t.end, progress: t.progress, dependencies: t.dependencies, custom_class: t.custom_class });

  async function load() {
    const res = await fetch(`/ui/gantt?project=${encodeURIComponent(project)}`, { headers: { Accept: 'application/json' } });
    if (!res.ok) { say(`Could not load the chart (${res.status}).`); return null; }
    const data = await res.json();
    byKey = new Map(data.tasks.map((t) => [t.id, t]));
    return data.tasks.map(toFrappe);
  }

  // Mirrors Frappe's own bar x: units from gantt_start, divided by the view's step, times the column width.
  function xOf(g, date) {
    const start = g.gantt_start;
    let units;
    if (g.config.unit === 'month') {
      const whole = (date.getFullYear() - start.getFullYear()) * 12 + date.getMonth() - start.getMonth();
      const days = new Date(date.getFullYear(), date.getMonth() + 1, 0).getDate();
      units = whole + (date.getDate() - 1) / days;
    } else {
      units = Math.round((date - start) / DAY);
    }
    return (units / g.config.step) * g.config.column_width;
  }

  function drawBaselines(g) {
    g.$svg.querySelectorAll('rect.baseline').forEach((r) => r.remove());
    for (const bar of g.bars || []) {
      const t = byKey.get(bar.task.id);
      if (!t) continue;
      const from = t.baseline_start || t.baseline_end;
      const to = t.baseline_end || t.baseline_start;
      if (!from) continue;
      const x1 = xOf(g, local(from));
      const x2 = xOf(g, new Date(local(to).getTime() + DAY));
      const rect = document.createElementNS(SVG, 'rect');
      rect.setAttribute('class', 'baseline');
      rect.setAttribute('x', String(x1));
      rect.setAttribute('width', String(Math.max(2, x2 - x1)));
      rect.setAttribute('y', String(bar.$bar.getY() + bar.$bar.getHeight() + 2));
      rect.setAttribute('height', '4');
      bar.group.appendChild(rect);
    }
  }

  async function reload() {
    const tasks = await load();
    if (tasks && chart) chart.refresh(tasks);
  }

  // Frappe truncates fractional columns when it turns a drop position into dates, so a Week-view drop can land a day early;
  // round the bar's own geometry instead. Day-unit views only (Day, Week).
  function barDates(g, id) {
    const bar = g.get_bar(id);
    const perPx = g.config.step / g.config.column_width;
    const first = Math.round(bar.$bar.getX() * perPx);
    const days = Math.max(1, Math.round(bar.$bar.getWidth() * perPx));
    const s = g.gantt_start;
    return [new Date(s.getFullYear(), s.getMonth(), s.getDate() + first), new Date(s.getFullYear(), s.getMonth(), s.getDate() + first + days - 1)];
  }

  async function onDateChange(task) {
    const t = byKey.get(task.id);
    if (!t) return;
    say('');
    // Month view snaps drops to whole months, which would save dates the user never chose.
    if (chart.config.unit !== 'day') {
      say('Switch to Day or Week to reschedule. Nothing was saved.');
      await reload();
      return;
    }
    const [start, end] = barDates(chart, task.id);
    const res = await fetch(`/ui/gantt/${encodeURIComponent(task.id)}`, {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf() },
      body: JSON.stringify({ revision: t.revision, start: ymd(start), end: ymd(end), shift: !!(shift && shift.checked) }),
    });
    if (res.status === 409) say('This task changed elsewhere; the chart was reloaded. Nothing was saved.');
    else if (!res.ok) {
      let text = `Save failed (${res.status}). Nothing was saved.`;
      try { const data = await res.json(); if (data && data.message) text = data.message; } catch (_) { /* keep the status text */ }
      say(text);
    } else {
      const data = await res.json();
      if (data.changed && data.changed.length) say(`Also moved: ${data.changed.join(', ')}`);
    }
    await reload();
  }

  function popup(ctx) {
    const t = byKey.get(ctx.task.id);
    if (!t) return false;
    ctx.set_title(`${t.id} ${t.name_html}`);
    ctx.set_subtitle(t.start === t.end ? t.start : `${t.start} → ${t.end}`);
    ctx.set_details(`<a href="/t/${encodeURIComponent(t.id)}">Open</a>`);
  }

  (async () => {
    const tasks = await load();
    if (!tasks) return;
    chart = new window.Gantt(root, tasks, {
      view_mode: 'Day',
      holidays: {},
      readonly_progress: true,
      // Dependents move only through the server's shift (the "Shift dependents" toggle), never on screen.
      move_dependencies: false,
      infinite_padding: false,
      view_mode_select: false,
      popup,
      on_date_change: onDateChange,
      on_view_change() { drawBaselines(this); },
    });
    document.querySelectorAll('[data-view]').forEach((b) => b.addEventListener('click', () => chart.change_view_mode(b.dataset.view, true)));
  })();
})();
