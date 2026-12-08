'use strict';
/* Tiny DOM toolkit: element builder, icons, menus, modals, toasts. */
const UI = (() => {
  function h(tag, attrs, ...kids) {
    const el = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v == null || v === false) continue;
      if (k === 'class') el.className = v;
      else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
      else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
      else if (k === 'html') el.innerHTML = v;
      else if (v === true) el.setAttribute(k, '');
      else el.setAttribute(k, v);
    }
    for (const kid of kids.flat()) if (kid != null && kid !== false) el.append(kid.nodeType ? kid : document.createTextNode(kid));
    return el;
  }

  const SVGNS = 'http://www.w3.org/2000/svg';
  function icon(name, cls = 'ico') {
    const svg = document.createElementNS(SVGNS, 'svg');
    svg.setAttribute('class', cls);
    svg.setAttribute('aria-hidden', 'true');
    const use = document.createElementNS(SVGNS, 'use');
    use.setAttribute('href', '#' + name);
    svg.append(use);
    return svg;
  }
  function typeTile(category, size = '') {
    return h('span', { class: `type-ic t-${category || 'general'} ${size}` }, icon('t-' + (category || 'general')));
  }

  // ---------------------------------------------------------------- context / dropdown menus
  let openMenu = null;
  function closeMenu() { if (openMenu) { openMenu.cleanup(); openMenu = null; } }

  /** items: [{label, icon, kbd, action, disabled, checked, danger, submenu}] or 'sep' */
  function menu(items, { x, y, anchor, align = 'left' } = {}) {
    closeMenu();
    const layer = document.getElementById('layer-menu');
    const el = h('div', { class: 'menu', role: 'menu' });
    const buttons = [];
    for (const it of items) {
      if (!it) continue; // an item this build leaves out
      if (it === 'sep') { el.append(h('div', { class: 'menu-sep', role: 'separator' })); continue; }
      if (it.heading) { el.append(h('div', { class: 'menu-heading' }, it.heading)); continue; }
      const b = h('button', {
        class: 'menu-item' + (it.danger ? ' danger' : ''), role: it.checked != null ? 'menuitemcheckbox' : 'menuitem',
        'aria-checked': it.checked != null ? String(!!it.checked) : null, disabled: it.disabled,
        onclick: () => { closeMenu(); it.action && it.action(); },
      },
      h('span', { class: 'menu-ic' }, it.checked ? icon('i-check') : it.icon ? icon(it.icon) : ''),
      h('span', { class: 'menu-label' }, it.label),
      it.kbd ? h('kbd', null, it.kbd) : '');
      buttons.push(b);
      el.append(b);
    }
    layer.append(el);
    const r = el.getBoundingClientRect();
    let left = x, top = y;
    if (anchor) {
      const a = anchor.getBoundingClientRect();
      left = align === 'right' ? a.right - r.width : a.left;
      top = a.bottom + 4;
    }
    left = Math.max(6, Math.min(left, innerWidth - r.width - 6));
    top = top + r.height > innerHeight - 6 ? Math.max(6, (anchor ? anchor.getBoundingClientRect().top - r.height - 4 : top - r.height)) : top;
    el.style.left = left + 'px';
    el.style.top = top + 'px';

    const onDown = (e) => { if (!el.contains(e.target) && !(anchor && anchor.contains(e.target))) closeMenu(); };
    const onKey = (e) => {
      const enabled = buttons.filter((b) => !b.disabled);
      const i = enabled.indexOf(document.activeElement);
      if (e.key === 'Escape') { e.preventDefault(); closeMenu(); anchor && anchor.focus(); }
      else if (e.key === 'ArrowDown') { e.preventDefault(); (enabled[i + 1] || enabled[0])?.focus(); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); (enabled[i - 1] || enabled[enabled.length - 1])?.focus(); }
    };
    setTimeout(() => { document.addEventListener('mousedown', onDown, true); }, 0);
    document.addEventListener('keydown', onKey, true);
    window.addEventListener('blur', closeMenu);
    openMenu = {
      el, anchor,
      cleanup() {
        document.removeEventListener('mousedown', onDown, true);
        document.removeEventListener('keydown', onKey, true);
        window.removeEventListener('blur', closeMenu);
        el.remove();
        anchor && anchor.classList.remove('open');
      },
    };
    anchor && anchor.classList.add('open');
    if (anchor) buttons.find((b) => !b.disabled)?.focus({ preventScroll: true });
    return openMenu;
  }

  // ---------------------------------------------------------------- modal dialogs
  const stack = [];
  function modal({ title, icon: ic, body, footer, width = 520, onClose, className = '' }) {
    const layer = document.getElementById('layer-modal');
    const prevFocus = document.activeElement;
    const scrim = h('div', { class: 'scrim' });
    const box = h('div', { class: 'dialog ' + className, role: 'dialog', 'aria-modal': 'true', 'aria-label': title, style: { width: width + 'px' } },
      h('div', { class: 'dialog-head' },
        ic ? h('span', { class: 'dialog-ic' }, ic.nodeType ? ic : icon(ic)) : '',
        h('h2', null, title),
        h('button', { class: 'icon-btn ghost', 'aria-label': 'Close', onclick: () => close() }, icon('i-x'))),
      h('div', { class: 'dialog-body' }, body),
      footer ? h('div', { class: 'dialog-foot' }, footer) : '');
    const wrap = h('div', { class: 'modal-wrap' }, scrim, box);
    layer.append(wrap);
    requestAnimationFrame(() => wrap.classList.add('in'));
    scrim.addEventListener('mousedown', () => close());
    const onKey = (e) => {
      if (stack[stack.length - 1] !== api) return;
      if (e.key === 'Escape') { e.preventDefault(); close(); }
      if (e.key === 'Tab') {
        const f = [...box.querySelectorAll('button, input, select, textarea, [tabindex]:not([tabindex="-1"])')].filter((x) => !x.disabled && x.offsetParent);
        if (!f.length) return;
        if (e.shiftKey && document.activeElement === f[0]) { e.preventDefault(); f[f.length - 1].focus(); }
        else if (!e.shiftKey && document.activeElement === f[f.length - 1]) { e.preventDefault(); f[0].focus(); }
      }
    };
    document.addEventListener('keydown', onKey, true);
    let closed = false;
    function close(result) {
      if (closed) return; closed = true;
      document.removeEventListener('keydown', onKey, true);
      stack.splice(stack.indexOf(api), 1);
      wrap.classList.remove('in');
      wrap.remove();
      onClose && onClose(result);
      prevFocus && prevFocus.focus && prevFocus.focus();
    }
    const api = { close, box };
    stack.push(api);
    setTimeout(() => (box.querySelector('[autofocus]') || box.querySelector('input, select, textarea, .btn.primary'))?.focus(), 30);
    return api;
  }
  const anyModal = () => stack.length > 0;

  // ---------------------------------------------------------------- toasts
  function toast(text, { kind = 'info', action, timeout = 3800 } = {}) {
    const layer = document.getElementById('layer-toast');
    const t = h('div', { class: 'toast ' + kind, role: 'status' },
      icon(kind === 'error' ? 'i-alert' : kind === 'success' ? 'i-check' : 'i-info'),
      h('span', null, text),
      action ? h('button', { class: 'toast-action', onclick: () => { action.run(); dismiss(); } }, action.label) : '');
    layer.append(t);
    requestAnimationFrame(() => t.classList.add('in'));
    const dismiss = () => { t.classList.remove('in'); setTimeout(() => t.remove(), 200); };
    setTimeout(dismiss, timeout);
  }

  function btn(label, { kind = '', icon: ic, onclick, disabled, title, type = 'button', kbd } = {}) {
    return h('button', { class: 'btn ' + kind, onclick, disabled, title, type }, ic ? icon(ic) : '', h('span', null, label), kbd ? h('kbd', null, kbd) : '');
  }

  function field(label, control, hint) {
    return h('label', { class: 'field' }, h('span', { class: 'field-label' }, label), control, hint ? h('span', { class: 'field-hint' }, hint) : '');
  }

  function toggle(checked, onchange, label) {
    const input = h('input', { type: 'checkbox', role: 'switch', checked, onchange: (e) => onchange(e.target.checked) });
    return h('label', { class: 'switch' }, input, h('span', { class: 'switch-track' }, h('span', { class: 'switch-thumb' })), label ? h('span', null, label) : '');
  }

  function checkbox(checked, onchange, label) {
    return h('label', { class: 'check' }, h('input', { type: 'checkbox', checked, onchange: (e) => onchange(e.target.checked) }), h('span', { class: 'check-box' }, icon('i-check')), h('span', null, label));
  }

  return { h, icon, typeTile, menu, closeMenu, modal, anyModal, toast, btn, field, toggle, checkbox };
})();
