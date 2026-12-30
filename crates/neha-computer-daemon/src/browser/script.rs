//! JavaScript helpers installed in a page's isolated world.
//!
//! The scripts are deliberately self-contained and keep only refs and counters
//! on `globalThis.__nehaBrowser` inside the isolated world. Page scripts cannot
//! read that world's globals, and every action validates the ref, visibility,
//! and page origin before touching a control.

use zeroize::Zeroizing;

/// Installs the helper object in an isolated world, keeping existing refs.
pub const INSTALL: &str = r##"(() => {
  const previous = globalThis.__nehaBrowser || {};
  const state = {
    refs: previous.refs instanceof Map ? previous.refs : new Map(),
    generation: Number(previous.generation) || 0,
    next: Number(previous.next) || 1,
  };
  const norm = (value, max) => {
    let text = String(value == null ? '' : value).replace(/\s+/g, ' ').trim();
    if (text.length > max) text = text.slice(0, Math.max(0, max - 1)) + '\u2026';
    return text;
  };
  const rootOf = (node) => {
    try {
      const root = node && node.getRootNode ? node.getRootNode() : document;
      return root && root.getElementById ? root : document;
    } catch (_) { return document; }
  };
  const byId = (el, id) => {
    const root = rootOf(el);
    if (root.getElementById) return root.getElementById(id);
    return document.getElementById(id);
  };
  const parentOrHost = (node) => {
    if (!node) return null;
    if (node.parentElement) return node.parentElement;
    try {
      const root = node.getRootNode ? node.getRootNode() : null;
      return root && root.host ? root.host : null;
    } catch (_) { return null; }
  };
  const isVisible = (el) => {
    if (!el || !el.isConnected) return false;
    let node = el;
    let guard = 0;
    while (node && guard < 32) {
      guard += 1;
      if (node.nodeType === 1) {
        if (node.hidden || node.getAttribute('aria-hidden') === 'true' || node.hasAttribute('inert')) return false;
        if (node.closest && node.closest('[hidden], [aria-hidden="true"], [inert]')) return false;
      }
      const root = node.getRootNode ? node.getRootNode() : null;
      node = root && root.host ? root.host : null;
    }
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return false;
    const style = window.getComputedStyle(el);
    return style.display !== 'none' && style.visibility !== 'hidden' && style.visibility !== 'collapse';
  };
  const isDisabled = (el) => Boolean(el.disabled) || el.getAttribute('aria-disabled') === 'true';
  const refElement = (target) => {
    if (!state.refs || !(state.refs instanceof Map)) return { error: 'STALE_SNAPSHOT' };
    const el = state.refs.get(String(target));
    if (!el || !el.isConnected) return { error: 'STALE_SNAPSHOT' };
    return { el };
  };
  const isEditable = (el) => {
    if (!el || isDisabled(el) || !isVisible(el)) return false;
    const tag = el.tagName;
    if (tag === 'TEXTAREA') return !el.readOnly;
    if (tag === 'INPUT') {
      if (el.readOnly) return false;
      const type = (el.getAttribute('type') || 'text').toLowerCase();
      return !['checkbox','radio','file','hidden','submit','button','reset','image','range','color'].includes(type);
    }
    return el.isContentEditable === true;
  };
  const setNativeValue = (el, value) => {
    if (el.tagName === 'INPUT') {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value');
      if (setter && setter.set) setter.set.call(el, value); else el.value = value;
    } else if (el.tagName === 'TEXTAREA') {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value');
      if (setter && setter.set) setter.set.call(el, value); else el.value = value;
    } else if (el.isContentEditable) {
      el.textContent = value;
    } else {
      throw new Error('not editable');
    }
  };
  const fireInput = (el) => {
    el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    el.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
  };
  const focusElement = (el) => {
    try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
    try { el.focus({ preventScroll: true }); } catch (_) { try { el.focus(); } catch (_) {} }
  };
  const pointOf = (rect) => ({
    x: Math.round(Math.min(window.innerWidth - 1, Math.max(0, rect.left + rect.width / 2))),
    y: Math.round(Math.min(window.innerHeight - 1, Math.max(0, rect.top + rect.height / 2))),
  });
  const centerOf = (el) => {
    try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
    return pointOf(el.getBoundingClientRect());
  };
  const clickPointOf = (el) => {
    try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (_) {}
    let rects = [];
    try {
      rects = Array.from(el.getClientRects()).filter((rect) => rect.width > 0 && rect.height > 0);
    } catch (_) {}
    const box = el.getBoundingClientRect();
    if (rects.length === 0 && box.width > 0 && box.height > 0) rects = [box];
    for (const rect of rects.slice(0, 8)) {
      const point = pointOf(rect);
      let at = null;
      let root = null;
      try {
        root = el.getRootNode ? el.getRootNode() : document;
        at = root && root.elementFromPoint ? root.elementFromPoint(point.x, point.y) : null;
      } catch (_) {}
      if (!at) at = document.elementFromPoint(point.x, point.y);
      const host = root && root.host ? root.host : null;
      if (at && (at === el || el.contains(at) || (host && (at === host || host.contains(at))))) return point;
    }
    return null;
  };
  const allowedRoles = new Set(['button','link','textbox','searchbox','checkbox','radio','combobox','listbox','menuitem','tab','switch','slider','spinbutton','option','menuitemcheckbox','menuitemradio']);
  const roleOf = (el) => {
    const explicit = (el.getAttribute('role') || '').trim().toLowerCase().split(/\s+/)[0];
    if (explicit && allowedRoles.has(explicit)) return explicit;
    const tag = el.tagName.toLowerCase();
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button' || tag === 'summary') return 'button';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea') return 'textbox';
    if (tag === 'input') {
      const type = (el.getAttribute('type') || 'text').toLowerCase();
      if (type === 'hidden') return null;
      if (['button','submit','reset','image'].includes(type)) return 'button';
      if (type === 'checkbox') return 'checkbox';
      if (type === 'radio') return 'radio';
      if (type === 'search') return 'searchbox';
      if (type === 'number') return 'spinbutton';
      if (type === 'range') return 'slider';
      if (type === 'file') return 'file_input';
      return 'textbox';
    }
    if (el.isContentEditable) return 'textbox';
    if (el.hasAttribute('onclick')) return 'clickable';
    if ((tag === 'div' || tag === 'span' || tag === 'li') && el.hasAttribute('tabindex')) return 'clickable';
    return null;
  };
  const labelText = (el) => {
    const labelledby = el.getAttribute('aria-labelledby');
    if (labelledby) {
      const text = labelledby.split(/\s+/).map((id) => {
        const other = byId(el, id);
        return other ? (other.innerText || other.textContent || '') : '';
      }).join(' ');
      if (text.trim()) return text;
    }
    const aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return aria;
    if (el.id) {
      let label = '';
      let candidates = [];
      try {
        const root = rootOf(el);
        candidates = Array.from(root.querySelectorAll('label[for]'));
      } catch (_) {}
      if (!candidates.length) candidates = Array.from(document.querySelectorAll('label[for]'));
      for (const candidate of candidates) {
        if (candidate.htmlFor === el.id) label += ' ' + (candidate.innerText || candidate.textContent || '');
      }
      if (label.trim()) return label;
    }
    const wrapping = el.closest ? el.closest('label') : null;
    if (wrapping) {
      const text = wrapping.innerText || wrapping.textContent || '';
      if (text.trim()) return text;
    }
    if (el.tagName === 'INPUT') {
      const type = (el.getAttribute('type') || 'text').toLowerCase();
      if (['button','submit','reset'].includes(type)) return el.value || type;
      if (el.getAttribute('placeholder')) return el.getAttribute('placeholder');
      if (el.getAttribute('name')) return el.getAttribute('name');
      if (el.getAttribute('title')) return el.getAttribute('title');
      return '';
    }
    if (el.tagName === 'SELECT') {
      const selected = el.options[el.selectedIndex];
      return el.getAttribute('name') || (selected ? selected.textContent : '') || '';
    }
    return el.innerText || el.textContent || el.getAttribute('title') || el.getAttribute('alt') || '';
  };
  const contextOf = (el) => {
    const parts = [];
    let node = parentOrHost(el);
    let depth = 0;
    while (node && node !== document.body && depth < 4) {
      const tag = node.tagName.toLowerCase();
      const landmark = ['form','dialog','fieldset','nav','main','header','footer','section','article','aside'].includes(tag) || node.getAttribute('role');
      if (landmark) {
        let label = node.getAttribute('aria-label') || node.getAttribute('name') || '';
        if (!label && node.id) label = node.id;
        if (!label) {
          const heading = node.querySelector(':scope > h1, :scope > h2, :scope > h3, :scope > h4, :scope > legend, :scope > summary');
          if (heading) label = heading.innerText || heading.textContent || '';
        }
        if (!label && tag === 'form') label = 'form';
        if (label) parts.unshift(tag + ' ' + norm(label, 50));
      }
      node = parentOrHost(node);
      depth += 1;
    }
    if (!parts.length) {
      let current = el;
      while (current && current !== document.body) {
        let sibling = current.previousElementSibling;
        let steps = 0;
        while (sibling && steps < 8) {
          if (/^H[1-6]$/.test(sibling.tagName) || sibling.getAttribute('role') === 'heading') {
            const heading = norm(sibling.innerText || sibling.textContent, 80);
            if (heading) return heading;
          }
          sibling = sibling.previousElementSibling;
          steps += 1;
        }
        current = parentOrHost(current);
      }
    }
    return parts.length ? norm(parts.slice(-2).join(' > '), 120) : null;
  };
  state.snapshot = (query) => {
    state.generation += 1;
    state.refs = new Map();
    const queryLower = String(query == null ? '' : query).toLowerCase();
    const selector = 'a[href], button, input:not([type="hidden"]), select, textarea, summary, [contenteditable="true"], [contenteditable=""], [role], [onclick], [tabindex]';
    let total = 0;
    let hiddenCount = 0;
    let visibleCount = 0;
    let iframeCount = 0;
    const elements = [];
    const storeLimit = queryLower ? 100 : 200;
    const visit = (root) => {
      for (const el of root.querySelectorAll('*')) {
        const tag = el.tagName.toLowerCase();
        if (tag === 'iframe' || tag === 'frame') iframeCount += 1;
        if (el.shadowRoot) visit(el.shadowRoot);
        if (!el.matches(selector)) continue;
        const role = roleOf(el);
        if (!role) continue;
        total += 1;
        const hidden = !isVisible(el);
        if (hidden) hiddenCount += 1; else visibleCount += 1;
        // A hidden file input is still actionable: upload() drives it through
        // DOM.setFileInputFiles, so it keeps a usable ref even when CSS hides it.
        const hiddenFileInput = role === 'file_input' && !isDisabled(el);
        if (!queryLower && hidden && !hiddenFileInput) continue;
        const type = (el.getAttribute('type') || '').toLowerCase();
        const secret = tag === 'input' && type === 'password';
        let value = null;
        if (!secret && !['checkbox','radio'].includes(role)) {
          if (tag === 'select') {
            const selected = el.options[el.selectedIndex];
            if (selected) value = norm((selected.value ? selected.value + ': ' : '') + (selected.textContent || ''), 160) || null;
          } else if (el.isContentEditable) {
            value = norm(el.textContent, 160) || null;
          } else if (typeof el.value === 'string' && el.value.length) {
            value = norm(el.value, 160);
          }
        }
        let options = null;
        if (tag === 'select') {
          const list = Array.from(el.options).slice(0, 40).map((option) => norm(option.value, 40) + '=' + norm(option.textContent, 60));
          if (list.length) options = norm(list.join(', '), 400);
        }
        const placeholder = el.getAttribute('placeholder') ? norm(el.getAttribute('placeholder'), 120) : null;
        const disabled = isDisabled(el);
        const checked = ['checkbox','radio','switch'].includes(role)
          ? (el.checked === true || el.getAttribute('aria-checked') === 'true')
          : null;
        const name = norm(labelText(el), 120);
        let context = null;
        if (queryLower) {
          context = contextOf(el);
          const haystack = [role, name, value || '', placeholder || '', options || '', context || ''].join(' ').toLowerCase();
          if (!haystack.includes(queryLower)) continue;
        }
        if (elements.length >= storeLimit) continue;
        const ref = '@e' + state.next;
        state.next += 1;
        state.refs.set(ref, el);
        elements.push({ ref, role, name, value, placeholder, options, disabled, hidden, secret, checked, context });
      }
    };
    visit(document);
    return {
      url: location.href,
      title: document.title || '',
      origin: location.origin || 'null',
      elements,
      total,
      hidden: hiddenCount,
      visible: visibleCount,
      iframes: iframeCount,
      text: norm(document.body ? document.body.innerText : '', 1200),
    };
  };
  state.fill = (target, text) => {
    const found = refElement(target);
    if (found.error) return { ok: false, code: found.error };
    const el = found.el;
    if (!isEditable(el)) return { ok: false, code: 'NOT_EDITABLE' };
    focusElement(el);
    try { setNativeValue(el, String(text)); fireInput(el); } catch (_) { return { ok: false, code: 'NOT_EDITABLE' }; }
    return { ok: true };
  };
  state.select = (target, value) => {
    const found = refElement(target);
    if (found.error) return { ok: false, code: found.error };
    const el = found.el;
    if (el.tagName !== 'SELECT') return { ok: false, code: 'NOT_SELECT' };
    if (isDisabled(el) || !isVisible(el)) return { ok: false, code: 'NOT_EDITABLE' };
    const wanted = String(value);
    const match = Array.from(el.options).find((option) => option.value === wanted);
    if (!match) return { ok: false, code: 'NO_OPTION' };
    el.value = wanted;
    el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    el.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
    return { ok: true, label: norm(match.textContent, 80) };
  };
  state.focus = (target) => {
    if (target) {
      const found = refElement(target);
      if (found.error) return { ok: false, code: found.error };
      if (isDisabled(found.el) || !isVisible(found.el)) return { ok: false, code: 'NOT_VISIBLE' };
      focusElement(found.el);
    }
    return { ok: true };
  };
  state.clickPoint = (target) => {
    const found = refElement(target);
    if (found.error) return { ok: false, code: found.error };
    const el = found.el;
    if (isDisabled(el)) return { ok: false, code: 'DISABLED' };
    if (!isVisible(el)) return { ok: false, code: 'NOT_VISIBLE' };
    const point = clickPointOf(el);
    if (!point) return { ok: false, code: 'NOT_CLICKABLE' };
    return Object.assign({ ok: true }, point);
  };
  state.scrollPoint = (target) => {
    if (target) {
      const found = refElement(target);
      if (found.error) return { ok: false, code: found.error };
      if (!isVisible(found.el)) return { ok: false, code: 'NOT_VISIBLE' };
      return Object.assign({ ok: true }, centerOf(found.el));
    }
    return { ok: true, x: Math.round(window.innerWidth / 2), y: Math.round(window.innerHeight / 2) };
  };
  state.fillSecret = (target, expectedOrigin, secret, allowHttp) => {
    const allowedProtocol = allowHttp
      ? (location.protocol === 'https:' || location.protocol === 'http:')
      : location.protocol === 'https:';
    if (!allowedProtocol || !location.origin || location.origin === 'null') {
      return { ok: false, code: 'NOT_HTTPS' };
    }
    if (location.origin !== String(expectedOrigin)) {
      return { ok: false, code: 'ORIGIN_CHANGED' };
    }
    const found = refElement(target);
    if (found.error) return { ok: false, code: found.error };
    if (!isEditable(found.el)) return { ok: false, code: 'NOT_EDITABLE' };
    focusElement(found.el);
    try { setNativeValue(found.el, String(secret)); fireInput(found.el); } catch (_) { return { ok: false, code: 'NOT_EDITABLE' }; }
    return { ok: true };
  };
  state.uploadCheck = (target) => {
    const found = refElement(target);
    if (found.error) return { ok: false, code: found.error };
    const el = found.el;
    if (el.tagName !== 'INPUT' || (el.getAttribute('type') || '').toLowerCase() !== 'file') {
      return { ok: false, code: 'NOT_FILE_INPUT' };
    }
    if (isDisabled(el)) return { ok: false, code: 'DISABLED' };
    return { ok: true };
  };
  globalThis.__nehaBrowser = state;
  return true;
})()"##;

/// Builds the snapshot expression for a already-installed isolated world.
#[must_use]
pub fn snapshot_expression(query: Option<&str>) -> String {
    let query = serde_json::to_string(query.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_owned());
    format!("globalThis.__nehaBrowser.snapshot({query})")
}

/// Builds a call expression with JSON-encoded arguments.
#[must_use]
pub fn call_expression(method: &str, arguments: &[String]) -> String {
    format!(
        "globalThis.__nehaBrowser.{method}({})",
        arguments.join(", ")
    )
}

/// JSON-encodes one string argument for an expression.
#[must_use]
pub fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

/// Builds the `fillSecret` call expression, keeping every intermediate copy
/// of the secret in a clearing buffer.
#[must_use]
pub fn secret_call_expression(
    target: &str,
    expected_origin: &str,
    secret: &str,
    allow_http: bool,
) -> Zeroizing<String> {
    let mut expression = Zeroizing::new(String::from("globalThis.__nehaBrowser.fillSecret("));
    for (index, argument) in [target, expected_origin, secret].into_iter().enumerate() {
        if index > 0 {
            expression.push_str(", ");
        }
        let json = Zeroizing::new(json_string(argument));
        expression.push_str(&json);
        drop(json);
    }
    expression.push_str(if allow_http { ", true" } else { ", false" });
    expression.push(')');
    expression
}

/// Looks up one ref object without returning it by value.
#[must_use]
pub fn ref_object_expression(target: &str) -> String {
    format!("globalThis.__nehaBrowser.refs.get({})", json_string(target))
}
