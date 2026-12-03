'use strict';
// A "Download video" button over any video the pointer is on (top page and embedded players).
// Clicking it sends the page (or the embed's own address) to Strata, which reads it with yt-dlp.
(() => {
  if (window.__strataVideoButton) return;
  window.__strataVideoButton = true;

  const MIN_W = 200, MIN_H = 110;
  let enabled = true;
  let host = null, btn = null, label = null;
  let target = null; // the <video> the button is showing for
  let hideTimer = null, resetTimer = null, frame = 0, lastX = -1, lastY = -1;

  chrome.storage.local.get({ videoButton: true }, (c) => { enabled = c.videoButton !== false; });
  chrome.storage.onChanged.addListener((ch) => { if (ch.videoButton) { enabled = ch.videoButton.newValue !== false; if (!enabled) hide(true); } });

  function build() {
    host = document.createElement('strata-video-button');
    host.style.cssText = 'all: initial; position: fixed; z-index: 2147483647; top: 0; left: 0; display: none;';
    const root = host.attachShadow({ mode: 'closed' });
    root.innerHTML = `<style>
      button { all: initial; box-sizing: border-box; display: inline-flex; align-items: center; gap: 6px; height: 28px; padding: 0 11px 0 9px;
        font: 600 12px/1 "Segoe UI", system-ui, -apple-system, sans-serif; color: #fff; background: rgba(20, 22, 26, .86);
        border: 1px solid rgba(255, 255, 255, .22); border-radius: 4px; cursor: pointer; white-space: nowrap; letter-spacing: .1px;
        box-shadow: 0 2px 8px rgba(0, 0, 0, .35); opacity: 0; transform: translateY(-3px); transition: opacity .14s ease-out, transform .14s ease-out, background-color .12s; }
      button.in { opacity: 1; transform: none; }
      button:hover { background: #1f6feb; border-color: #1f6feb; }
      button:focus-visible { outline: 2px solid #fff; outline-offset: 1px; }
      button.ok { background: #138a4c; border-color: #138a4c; }
      button.bad { background: #b42318; border-color: #b42318; }
      svg { width: 15px; height: 15px; flex: none; fill: none; stroke: currentColor; stroke-width: 2.2; stroke-linecap: round; stroke-linejoin: round; }
      @media (prefers-reduced-motion: reduce) { button { transition: none; transform: none; } }
    </style><button type="button" title="Download this video with Strata"><svg viewBox="0 0 24 24"><path d="M12 4v11"/><path d="m7 10 5 5 5-5"/><path d="M5 20h14"/></svg><span>Download video</span></button>`;
    btn = root.querySelector('button');
    label = root.querySelector('span');
    btn.addEventListener('click', (e) => { e.preventDefault(); e.stopPropagation(); send(); }, true);
    for (const ev of ['mousedown', 'mouseup', 'pointerdown', 'pointerup', 'dblclick']) btn.addEventListener(ev, (e) => e.stopPropagation(), true);
    btn.addEventListener('mouseenter', () => clearTimeout(hideTimer));
    btn.addEventListener('mouseleave', () => scheduleHide());
    attach();
  }

  // In fullscreen only the fullscreen element is drawn, so the button has to live inside it.
  function attach() {
    if (!host) return;
    const fs = document.fullscreenElement || document.webkitFullscreenElement;
    const parent = fs && fs.tagName !== 'VIDEO' ? fs : document.documentElement;
    if (host.parentNode !== parent) parent.appendChild(host);
  }

  const usable = (v) => {
    const r = v.getBoundingClientRect();
    if (r.width < MIN_W || r.height < MIN_H || r.bottom < 0 || r.right < 0 || r.top > innerHeight || r.left > innerWidth) return null;
    const cs = getComputedStyle(v);
    if (cs.visibility === 'hidden' || cs.display === 'none' || Number(cs.opacity) < 0.1) return null;
    return r;
  };

  function videoAt(x, y) {
    let best = null, area = 0;
    for (const v of document.getElementsByTagName('video')) {
      const r = usable(v);
      if (!r || x < r.left || x > r.right || y < r.top || y > r.bottom) continue;
      if (r.width * r.height > area) { best = v; area = r.width * r.height; }
    }
    return best;
  }

  function place() {
    if (!target || !host) return;
    const r = usable(target);
    if (!r) return hide(true);
    const w = btn.offsetWidth || 130;
    const x = Math.max(4, Math.min(innerWidth - w - 4, r.right - w - 10));
    const y = Math.max(4, r.top + 10);
    host.style.transform = `translate(${Math.round(x)}px, ${Math.round(y)}px)`;
  }

  function show(v) {
    if (!enabled) return;
    if (!host) build();
    attach();
    clearTimeout(hideTimer);
    if (target !== v) { target = v; resetLabel(); }
    host.style.display = 'block';
    place();
    requestAnimationFrame(() => btn.classList.add('in'));
  }

  function hide(now) {
    clearTimeout(hideTimer);
    if (!host) return;
    btn.classList.remove('in');
    const done = () => { host.style.display = 'none'; target = null; };
    if (now) done(); else hideTimer = setTimeout(done, 160);
  }
  const scheduleHide = () => { clearTimeout(hideTimer); hideTimer = setTimeout(() => hide(false), 1600); };

  function resetLabel() {
    clearTimeout(resetTimer);
    if (!btn) return;
    btn.classList.remove('ok', 'bad');
    btn.disabled = false;
    label.textContent = 'Download video';
  }

  // The address to hand Strata: a preview inside a link means that link's video; otherwise this
  // page (or, in an embedded player's frame, the embed's own address).
  function pageFor(v) {
    const a = v.closest('a[href]');
    if (a && /^https?:/i.test(a.href) && a.href !== location.href) return { url: a.href, title: '' };
    return { url: location.href, title: window.top === window ? document.title : '' };
  }

  function send() {
    if (!target) return;
    const { url, title } = pageFor(target);
    const src = target.currentSrc || target.src || '';
    const media = /^https?:/i.test(src) ? src : '';
    btn.disabled = true;
    label.textContent = 'Sending…';
    let answered = false;
    const finish = (ok, text) => {
      if (answered) return;
      answered = true;
      btn.disabled = false;
      btn.classList.toggle('ok', ok);
      btn.classList.toggle('bad', !ok);
      label.textContent = text;
      clearTimeout(resetTimer);
      resetTimer = setTimeout(resetLabel, ok ? 2200 : 4000);
    };
    setTimeout(() => finish(false, 'Strata did not answer'), 8000);
    try {
      chrome.runtime.sendMessage({ type: 'video', url, title, media }, (r) => {
        if (chrome.runtime.lastError) return finish(false, 'Reload the page to use Strata');
        finish(!!r?.ok, r?.ok ? 'Sent to Strata' : "Strata isn't running");
      });
    } catch {
      finish(false, 'Reload the page to use Strata'); // the extension was updated under this page
    }
  }

  function onMove(e) {
    lastX = e.clientX; lastY = e.clientY;
    if (frame) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      if (!enabled) return;
      if (btn && btn.matches(':hover')) return;
      const v = videoAt(lastX, lastY);
      if (v) show(v);
      else if (target) scheduleHide();
    });
  }

  document.addEventListener('mousemove', onMove, { passive: true, capture: true });
  document.addEventListener('mouseleave', () => target && scheduleHide(), { passive: true });
  addEventListener('scroll', () => target && place(), { passive: true, capture: true });
  addEventListener('resize', () => target && place(), { passive: true });
  for (const ev of ['fullscreenchange', 'webkitfullscreenchange']) document.addEventListener(ev, () => { attach(); place(); });
})();
