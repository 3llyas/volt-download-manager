'use strict';
/* Shared formatting helpers (sizes, speeds, times, categories). */
const Fmt = (() => {
  const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'];
  function size(b) {
    if (b == null || b < 0) return '—';
    if (b < 1024) return b + ' B';
    let i = 0, v = b;
    while (v >= 1024 && i < UNITS.length - 1) { v /= 1024; i++; }
    return (v >= 100 ? v.toFixed(0) : v >= 10 ? v.toFixed(1) : v.toFixed(2)) + ' ' + UNITS[i];
  }
  function speed(bps) { return bps > 0 ? size(Math.round(bps)) + '/s' : ''; }
  function duration(sec) {
    if (sec == null || sec < 0 || !isFinite(sec)) return '';
    sec = Math.round(sec);
    if (sec < 60) return sec + ' sec';
    const h = Math.floor(sec / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
    if (h > 48) return Math.round(h / 24) + ' days';
    if (h) return `${h} hr ${m} min`;
    return `${m} min ${String(s).padStart(2, '0')} sec`;
  }
  function date(ts) {
    if (!ts) return '';
    const d = new Date(ts), now = new Date();
    const time = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
    if (d.toDateString() === now.toDateString()) return 'Today, ' + time;
    const y = new Date(now); y.setDate(now.getDate() - 1);
    if (d.toDateString() === y.toDateString()) return 'Yesterday, ' + time;
    return d.toLocaleDateString([], { day: 'numeric', month: 'short', year: d.getFullYear() === now.getFullYear() ? undefined : 'numeric' }) + ', ' + time;
  }
  function pct(item) {
    if (item.status === 'completed') return 100;
    if (!(item.size > 0)) return null;
    return Math.min(100, (item.downloaded / item.size) * 100);
  }
  const CATS = [
    { id: 'general', name: 'General' },
    { id: 'compressed', name: 'Compressed' },
    { id: 'documents', name: 'Documents' },
    { id: 'music', name: 'Music' },
    { id: 'programs', name: 'Programs' },
    { id: 'video', name: 'Video' },
    { id: 'images', name: 'Images' },
  ];
  const catName = (id) => (CATS.find((c) => c.id === id) || CATS[0]).name;
  const STATUS = {
    downloading: 'Downloading', connecting: 'Connecting…', paused: 'Paused', queued: 'Queued',
    completed: 'Complete', error: 'Failed', finishing: 'Finishing…',
  };
  return { size, speed, duration, date, pct, CATS, catName, STATUS };
})();
