/*
 * Glue between htmx, AdminLTE Lite and the server. Plain ES5, no build step.
 *
 * - CSRF: every htmx request sends X-CSRF-TOKEN from <meta name="csrf-token">.
 * - Flash: server-rendered <template data-flash="success|danger|…" data-message="…">
 *   and HX-Trigger {"toast": {...}} both become AdminLTE toasts.
 * - Swaps: AdminLTE widgets are wired again in swapped content; on boosted
 *   navigation (body swap) open modals are closed first and the toast
 *   container survives the swap. A boosted page whose CSS or JS changed (a
 *   deploy: asset URLs carry a content hash) loads in full instead, since a
 *   body swap keeps the old <head>.
 * - Errors: failed requests show a toast instead of failing silently.
 * - Busy buttons: a write (POST/PATCH/DELETE, htmx or a plain form) shows
 *   AdminLTE's .is-loading spinner on its button and cannot be sent twice.
 * - Skeletons (AdminLTE Lite .skeleton): a page navigation that takes more
 *   than a moment shows a placeholder layout in the content area; images
 *   marked data-skeleton shimmer until they arrive; charts shimmer until
 *   drawn (CSS .chart:empty).
 * - Tooltips: any element with a title gets AdminLTE's tooltip, not the
 *   browser's (AdminLTE itself only picks up links, buttons and
 *   data-toggle="tooltip"). Text cut short with an ellipsis carries its
 *   whole text in data-full: the tooltip shows it only while it is cut.
 */
(function (w, d) {
  'use strict';

  // Before AdminLTE's own (bubbling) listeners see the event: mark a titled
  // element so AdminLTE shows its tooltip. Form controls keep the browser's
  // (a select's title is its accessible name, not a hint).
  var TITLED = '[title]:not([data-toggle]):not(input):not(select):not(textarea):not(option):not(iframe)';
  function markTooltip(e) {
    var cut = e.target && e.target.closest ? e.target.closest('[data-full]') : null;
    if (cut) {
      if (cut.scrollWidth > cut.clientWidth) {
        cut.setAttribute('title', cut.getAttribute('data-full'));
        cut.setAttribute('data-toggle', 'tooltip');
      } else {
        cut.removeAttribute('title');
        cut.removeAttribute('data-original-title');
        cut.removeAttribute('data-toggle');
      }
    }
    var el = e.target && e.target.closest ? e.target.closest(TITLED) : null;
    if (el && el.getAttribute('title')) el.setAttribute('data-toggle', 'tooltip');
  }
  d.addEventListener('mouseover', markTooltip, true);
  d.addEventListener('focusin', markTooltip, true);

  function meta(name) {
    var m = d.querySelector('meta[name="' + name + '"]');
    return m ? m.getAttribute('content') : '';
  }

  function message(key) {
    return d.body.getAttribute('data-msg-' + key) || '';
  }

  function showFlashes(ctx) {
    Array.prototype.forEach.call((ctx || d).querySelectorAll('[data-flash]'), function (el) {
      w.AdminLTE.toast({ type: el.getAttribute('data-flash'), message: el.getAttribute('data-message') });
      el.remove();
    });
  }

  d.addEventListener('htmx:configRequest', function (e) {
    var token = meta('csrf-token');
    if (token) e.detail.headers['X-CSRF-TOKEN'] = token;
    // A boosted form keeps the action it had when the page loaded; one that
    // Alpine fills in later (a dialog shared by every row) is sent to its
    // current action.
    var form = e.detail.elt;
    if (form && form.tagName === 'FORM' && form.hasAttribute('x-bind:action')) {
      e.detail.path = form.getAttribute('action');
    }
  });

  // HX-Trigger: {"toast": {"type": "success", "message": "…"}}
  d.addEventListener('toast', function (e) {
    if (e.detail && e.detail.message) w.AdminLTE.toast(e.detail);
  });

  // Asset versions in a page: "/ui/app.css" -> "21560ff87a63".
  var ASSET = /(?:href|src)="(\/ui\/[^"?]+)\?v=([0-9a-f]+)"/g;
  function assetVersions(html) {
    var out = {}, m;
    ASSET.lastIndex = 0;
    while ((m = ASSET.exec(html))) out[m[1]] = m[2];
    return out;
  }
  function assetsChanged(html) {
    var next = assetVersions(html), now = assetVersions(d.head.innerHTML);
    for (var path in next) {
      if (Object.prototype.hasOwnProperty.call(now, path) && now[path] !== next[path]) return true;
    }
    return false;
  }

  var kept = [];
  d.addEventListener('htmx:beforeSwap', function (e) {
    if (e.detail.target !== d.body) return;
    var xhr = e.detail.xhr, verb = e.detail.requestConfig && e.detail.requestConfig.verb;
    if (verb === 'get' && xhr && xhr.status === 200 && assetsChanged(xhr.responseText)) {
      e.detail.shouldSwap = false;
      w.location.assign(xhr.responseURL || w.location.href);
      return;
    }
    Array.prototype.forEach.call(d.querySelectorAll('.modal.in'), function (m) { w.AdminLTE.closeModal(m); });
    kept = Array.prototype.slice.call(d.body.querySelectorAll(':scope > .toast-container'));
  });

  d.addEventListener('htmx:afterSwap', function (e) {
    if (e.detail.target !== d.body) return;
    kept.forEach(function (node) { d.body.appendChild(node); });
    kept = [];
  });

  // Writes are sent once. htmx: the triggering button (or the form's
  // submitter) spins and is disabled until the answer; a second request
  // from the same element is cancelled. Plain forms (hx-boost="false"): a
  // second submit is blocked; the page normally navigates away, and a form
  // that does not (a file download) is released after a few seconds.
  function busyButtons(elt, evt) {
    if (elt.tagName === 'BUTTON' || elt.tagName === 'A') return [elt];
    if (elt.tagName !== 'FORM') return [];
    var submitter = evt && evt.submitter;
    if (submitter) return [submitter];
    return Array.prototype.slice.call(elt.querySelectorAll('button[type="submit"], button:not([type])'));
  }
  function markBusy(buttons) {
    buttons.forEach(function (b) {
      b.classList.add('is-loading');
      b.setAttribute('aria-busy', 'true');
      if (b.tagName === 'BUTTON') b.disabled = true;
    });
  }
  function clearBusy(buttons) {
    buttons.forEach(function (b) {
      b.classList.remove('is-loading');
      b.removeAttribute('aria-busy');
      if (b.tagName === 'BUTTON') b.disabled = false;
    });
  }
  // htmx would queue a second write from the same element and send it once
  // the first is done; htmx:confirm runs before that queueing, so drop it here.
  d.addEventListener('htmx:confirm', function (e) {
    if (e.detail.verb !== 'get' && e.detail.elt && e.detail.elt._busy) e.preventDefault();
  });

  // Confirmations use the page's #ask-modal (views.AskModal), never the
  // browser's confirm() box. The asking element (or its closest ancestor
  // carrying them) may set data-confirm-title, data-confirm-label and
  // data-confirm-tone="primary"; the question is the dialog's body.
  var askYes = null;
  function ask(source, question, yes) {
    var m = d.getElementById('ask-modal');
    if (!m) { if (w.confirm(question)) yes(); return; }
    var holder = (source && source.closest && source.closest('[data-confirm-title],[data-confirm-label],[data-confirm-tone]')) || source;
    var get = function (name) { return holder && holder.getAttribute ? holder.getAttribute('data-confirm-' + name) : null; };
    var primary = get('tone') === 'primary';
    var ok = m.querySelector('[data-ask-ok]');
    m.classList.toggle('modal-danger', !primary);
    ok.classList.toggle('btn-danger', !primary);
    ok.classList.toggle('btn-primary', primary);
    var icon = m.querySelector('[data-ask-icon]');
    icon.classList.toggle('fa-exclamation-triangle', !primary);
    icon.classList.toggle('fa-question-circle', primary);
    d.getElementById('ask-modal-title').textContent = get('title') || m.getAttribute('data-title');
    d.getElementById('ask-modal-body').textContent = question;
    ok.textContent = get('label') || m.getAttribute('data-label');
    askYes = yes;
    w.AdminLTE.openModal(m);
  }
  d.addEventListener('click', function (e) {
    var ok = e.target.closest && e.target.closest('#ask-modal [data-ask-ok]');
    if (!ok) return;
    var yes = askYes;
    askYes = null;
    w.AdminLTE.closeModal('#ask-modal');
    if (yes) yes();
  });
  // Closed any other way (Cancel, ×, Escape, backdrop): nothing happens.
  d.addEventListener('alte:modal:close', function (e) {
    if (e.target && e.target.id === 'ask-modal') askYes = null;
  });
  // <form data-dirty-form>: an edit marks it .is-dirty (its "unsaved" note
  // shows) until it is sent, and so does coming back refused (its fields
  // hold what was typed, not what is stored). Leaving the page, or closing
  // the modal it sits in, meanwhile asks first.
  function markDirty(e) {
    var form = e.target && e.target.closest && e.target.closest('form[data-dirty-form]');
    if (form && (e.target.name || e.target.isContentEditable) && e.target.name !== 'card') form.classList.add('is-dirty');
  }
  d.addEventListener('input', markDirty);
  d.addEventListener('change', markDirty);
  d.addEventListener('submit', function (e) {
    if (e.target.classList) e.target.classList.remove('is-dirty');
  }, true);
  d.addEventListener('htmx:load', function (e) {
    Array.prototype.forEach.call(e.target.querySelectorAll('form[data-dirty-form]'), function (f) {
      if (f.querySelector('.has-error')) f.classList.add('is-dirty');
    });
  });
  function discardChanges(scope, then) {
    var holder = d.createElement('span');
    holder.setAttribute('data-confirm-title', message('unsaved-title'));
    holder.setAttribute('data-confirm-label', message('unsaved-discard'));
    ask(holder, message('unsaved'), function () {
      Array.prototype.forEach.call(scope.querySelectorAll('form.is-dirty'), function (f) { f.classList.remove('is-dirty'); });
      then();
    });
  }
  w.addEventListener('beforeunload', function (e) {
    if (d.querySelector('form.is-dirty')) { e.preventDefault(); e.returnValue = ''; }
  });
  d.addEventListener('htmx:confirm', function (e) {
    if (e.defaultPrevented || !d.querySelector('form.is-dirty') || e.detail.verb !== 'get' || !e.detail.elt || e.detail.elt.tagName !== 'A') return;
    e.preventDefault();
    discardChanges(d, function () { e.detail.issueRequest(true); });
  });
  // Captured ahead of the modal's own handlers (×, Cancel, backdrop, Escape).
  function guardModal(e, modal) {
    if (!modal || modal.id === 'ask-modal' || !modal.querySelector('form.is-dirty')) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    discardChanges(modal, function () { w.AdminLTE.closeModal(modal); });
  }
  d.addEventListener('click', function (e) {
    var t = e.target;
    var dismiss = t.closest && t.closest('[data-dismiss="modal"]');
    if (dismiss) return guardModal(e, dismiss.closest('.modal'));
    if (t.classList && t.classList.contains('modal') && t.classList.contains('in') && t.getAttribute('data-backdrop') !== 'static') guardModal(e, t);
  }, true);
  d.addEventListener('keydown', function (e) {
    if (e.key !== 'Escape' && e.key !== 'Esc') return;
    var open = d.querySelectorAll('.modal.in');
    var top = open[open.length - 1];
    if (top && top.getAttribute('data-keyboard') !== 'false') guardModal(e, top);
  }, true);
  // hx-confirm="question": ask in the dialog, then send the request.
  d.addEventListener('htmx:confirm', function (e) {
    if (e.defaultPrevented || !e.detail.question) return;
    e.preventDefault();
    ask(e.detail.elt, e.detail.question, function () { e.detail.issueRequest(true); });
  });
  d.addEventListener('htmx:beforeRequest', function (e) {
    var cfg = e.detail.requestConfig;
    if (!cfg || cfg.verb === 'get') return;
    var elt = e.detail.elt;
    if (elt._busy) { e.preventDefault(); return; }
    elt._busy = busyButtons(elt, cfg.triggeringEvent);
    markBusy(elt._busy);
  });
  d.addEventListener('htmx:afterRequest', function (e) {
    var elt = e.detail.elt;
    if (!elt || !elt._busy) return;
    // Success that navigates on: stay busy until the next page replaces it.
    var xhr = e.detail.xhr;
    // (htmx leaves detail.successful unset on these answers: read the status.)
    if (xhr && xhr.status >= 200 && xhr.status < 300 && (xhr.getResponseHeader('HX-Location') || xhr.getResponseHeader('HX-Redirect'))) return;
    clearBusy(elt._busy);
    elt._busy = null;
  });
  d.addEventListener('submit', function (e) {
    var form = e.target;
    if (e.defaultPrevented || !form || (form.method || '').toLowerCase() !== 'post') return; // htmx handles its own
    if (form._submitting) { e.preventDefault(); return; }
    var buttons = busyButtons(form, e);
    form._submitting = true;
    // After the browser has read the form (a disabled submitter would drop its value).
    setTimeout(function () { markBusy(buttons); }, 0);
    setTimeout(function () { form._submitting = false; clearBusy(buttons); }, 8000);
  });
  // Back/forward cache: a page left mid-submit comes back usable.
  w.addEventListener('pageshow', function (e) {
    if (!e.persisted) return;
    Array.prototype.forEach.call(d.querySelectorAll('form'), function (f) { f._submitting = false; });
    clearBusy(Array.prototype.slice.call(d.querySelectorAll('.is-loading[aria-busy]')));
  });

  // Page navigation (boosted link, filter form, HX-Location): after 250 ms
  // the content area is covered by a skeleton; a failed request restores
  // the page, a successful one replaces the whole body anyway.
  var navTimer = null;
  function skeletonLines(n) {
    var out = '';
    for (var i = 0; i < n; i++) out += '<span class="skeleton' + (i === n - 1 ? ' skeleton-short' : '') + '"></span>';
    return out;
  }
  function skeletonBox(lines) {
    return '<div class="box"><div class="box-header with-border"><span class="skeleton skeleton-title"></span></div>' +
      '<div class="box-body">' + skeletonLines(lines) + '</div></div>';
  }
  function showNavSkeleton() {
    var main = d.getElementById('main');
    if (!main || main.querySelector(':scope > .nav-skeleton')) return;
    var el = d.createElement('div');
    el.className = 'nav-skeleton';
    el.setAttribute('aria-busy', 'true');
    el.setAttribute('aria-label', message('loading'));
    el.innerHTML =
      '<section class="content-header"><span class="skeleton skeleton-title"></span><span class="skeleton skeleton-short"></span></section>' +
      '<section class="content"><div class="row">' +
      [1, 2, 3].map(function () { return '<div class="col-md-4">' + skeletonBox(3) + '</div>'; }).join('') +
      '</div>' + skeletonBox(6) + '</section>';
    main.classList.add('is-navigating');
    main.appendChild(el);
  }
  function hideNavSkeleton() {
    clearTimeout(navTimer);
    navTimer = null;
    var main = d.getElementById('main');
    if (!main) return;
    main.classList.remove('is-navigating');
    var el = main.querySelector(':scope > .nav-skeleton');
    if (el) el.remove();
  }
  d.addEventListener('htmx:beforeRequest', function (e) {
    var cfg = e.detail.requestConfig;
    if (e.detail.target !== d.body || !cfg || cfg.verb !== 'get') return;
    clearTimeout(navTimer);
    navTimer = setTimeout(showNavSkeleton, 250);
  });
  d.addEventListener('htmx:afterRequest', function (e) {
    if (e.detail.target === d.body) hideNavSkeleton();
  });
  d.addEventListener('htmx:historyRestore', hideNavSkeleton);

  // <img data-skeleton>: shimmer until the image has loaded (or failed).
  function initImages(ctx) {
    Array.prototype.forEach.call((ctx || d).querySelectorAll('img[data-skeleton]'), function (img) {
      if (img._skeleton) return;
      img._skeleton = true;
      if (img.complete && img.naturalWidth > 0) return;
      img.classList.add('img-loading');
      var done = function () { img.classList.remove('img-loading'); };
      img.addEventListener('load', done, { once: true });
      img.addEventListener('error', done, { once: true });
    });
  }

  // <div data-line-chart='{"labels":[…],"series":[…]}'> → AdminLTE.lineChart
  function initCharts(ctx) {
    Array.prototype.forEach.call((ctx || d).querySelectorAll('[data-line-chart]'), function (el) {
      if (el._chart) return;
      try { el._chart = w.AdminLTE.lineChart(el, JSON.parse(el.getAttribute('data-line-chart'))); } catch (err) { /* keep the data table */ }
    });
  }

  // <div data-turnstile="site key">: Cloudflare Turnstile, rendered
  // explicitly so it also appears after a boosted navigation (the script's
  // implicit rendering only scans the first page load). The script is
  // loaded on the first page that needs it.
  var turnstileURL = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=appTurnstileReady';
  function initTurnstile(ctx) {
    var boxes = (ctx || d).querySelectorAll('[data-turnstile]');
    if (!boxes.length) return;
    if (!w.turnstile) {
      if (!d.querySelector('script[data-turnstile-api]')) {
        w.appTurnstileReady = function () { initTurnstile(); };
        var s = d.createElement('script');
        s.src = turnstileURL;
        s.async = true;
        s.setAttribute('data-turnstile-api', '');
        d.head.appendChild(s);
      }
      return;
    }
    Array.prototype.forEach.call(boxes, function (el) {
      if (el._turnstile) return;
      el._turnstile = true;
      w.turnstile.render(el, {
        sitekey: el.getAttribute('data-turnstile'),
        language: el.getAttribute('data-language') || 'auto',
        theme: d.documentElement.getAttribute('data-theme') === 'dark' ? 'dark' : 'light',
        action: 'login'
      });
    });
  }

  // [data-masonry] with two .masonry-column children: split the boxes
  // ([data-order]) by measured height so the taller column is as short as
  // possible, each column in data-order (same search as admin/features.rs
  // `columns`, which splits them by estimate). Skipped while the columns
  // are stacked (small screens show one column in reading order).
  function layoutMasonry(ctx) {
    Array.prototype.forEach.call((ctx || d).querySelectorAll('[data-masonry]'), function (root) {
      var columns = root.querySelectorAll(':scope > .masonry-column');
      if (columns.length !== 2 || w.getComputedStyle(columns[0]).display === 'contents') return;
      var items = Array.prototype.slice.call(root.querySelectorAll(':scope > .masonry-column > [data-order]'));
      if (items.length < 2 || items.length > 16) return;
      items.sort(function (a, b) { return a.getAttribute('data-order') - b.getAttribute('data-order'); });
      var gap = parseFloat(w.getComputedStyle(items[0]).marginBottom) || 0;
      var heights = items.map(function (item) { return item.offsetHeight + gap; });
      var best = -1, bestMask = 0;
      for (var mask = 0; mask < 1 << (items.length - 1); mask++) {
        var left = 0, right = 0;
        for (var i = 0; i < items.length; i++) {
          if (i > 0 && mask & (1 << (i - 1))) right += heights[i]; else left += heights[i];
        }
        var taller = Math.max(left, right);
        if (best < 0 || taller < best - 1) { best = taller; bestMask = mask; }
      }
      var target = items.map(function (item, i) { return columns[i > 0 && bestMask & (1 << (i - 1)) ? 1 : 0]; });
      // Unchanged split: leave the DOM alone (keeps focus in a form).
      if (items.every(function (item, i) { return item.parentNode === target[i]; })) return;
      items.forEach(function (item, i) { target[i].appendChild(item); });
    });
  }
  w.addEventListener('load', function () { layoutMasonry(); });
  var masonryTimer = null;
  w.addEventListener('resize', function () {
    clearTimeout(masonryTimer);
    masonryTimer = setTimeout(function () { layoutMasonry(); }, 150);
  });

  d.addEventListener('htmx:afterSettle', function (e) {
    var el = e.detail.elt && e.detail.elt.isConnected ? e.detail.elt : d.body;
    layoutMasonry(el);
    initTurnstile(el);
    initCharts(el);
    initImages(el);
    w.AdminLTE.initForms(el);
    w.AdminLTE.initA11y(el);
    Array.prototype.forEach.call(el.querySelectorAll('[data-widget="datatable"]'), function (t) {
      if (!t._dataTable) w.AdminLTE.DataTable(t);
    });
    showFlashes(el);
  });

  // A request fired from inside a modal closes it once it succeeds (confirm
  // dialogs) — unless it swaps content inside that same modal: a settings
  // modal opening a sub-form, going Back, showing a test result, or a form
  // coming back with its errors (422). An outerHTML swap detaches the old
  // target, so its replacement is found by id.
  d.addEventListener('htmx:afterRequest', function (e) {
    if (!e.detail.successful || (e.detail.xhr && e.detail.xhr.status === 422)) return;
    var modal = e.detail.elt.closest && e.detail.elt.closest('.modal.in');
    if (!modal) return;
    var target = e.detail.target;
    if (target && target !== modal && (modal.contains(target) || (target.id && modal.querySelector('#' + CSS.escape(target.id))))) return;
    w.AdminLTE.closeModal(modal);
  });

  d.addEventListener('htmx:responseError', function (e) {
    var xhr = e.detail.xhr, status = xhr ? xhr.status : 0;
    var expired = xhr && xhr.getResponseHeader('X-CSRF-Error') === 'token-mismatch';
    w.AdminLTE.toast({ type: 'danger', message: message(expired ? 'expired' : status === 403 ? 'forbidden' : 'error') });
  });

  // <form data-confirm="question">: a plain (or boosted) form asks in the
  // same dialog before it is sent; confirmed, it submits again unasked.
  d.addEventListener('submit', function (e) {
    var form = e.target;
    var question = form && form.getAttribute && form.getAttribute('data-confirm');
    if (!question) return;
    if (form._confirmed) { form._confirmed = false; return; }
    e.preventDefault();
    e.stopImmediatePropagation();
    var submitter = e.submitter;
    ask(form, question, function () {
      form._confirmed = true;
      form.requestSubmit(submitter && submitter.form === form ? submitter : undefined);
    });
  }, true);
  // <input data-select-on-focus>: selects its text (a link to copy).
  d.addEventListener('focusin', function (e) {
    if (e.target && e.target.hasAttribute && e.target.hasAttribute('data-select-on-focus')) e.target.select();
  });

  d.addEventListener('htmx:sendError', function () {
    w.AdminLTE.toast({ type: 'danger', message: message('offline') });
  });

  // Switching off a feature marked data-confirm-off asks first: the switch
  // goes back on and htmx never sees the change (capture phase) until the
  // dialog is confirmed, which switches it off again and lets it through.
  d.addEventListener('change', function (e) {
    var el = e.target;
    var question = el && el.getAttribute && el.getAttribute('data-confirm-off');
    if (!question || el.checked) return;
    if (el._confirmedOff) { el._confirmedOff = false; return; }
    e.stopPropagation();
    el.checked = true;
    ask(el, question, function () {
      el.checked = false;
      el._confirmedOff = true;
      el.dispatchEvent(new Event('change', { bubbles: true }));
    });
  }, true);

  // Passkeys (WebAuthn). The server sends the options as JSON with binary
  // fields in base64url; the browser wants ArrayBuffers, and its answer goes
  // back base64url-encoded in one form field (credential). Every answer is
  // {redirect} (the next page shows the flash) or {error} (shown as a toast).
  function fromB64url(s) {
    s = s.replace(/-/g, '+').replace(/_/g, '/');
    while (s.length % 4) s += '=';
    var bin = w.atob(s), bytes = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return bytes.buffer;
  }
  function toB64url(buf) {
    var bytes = new Uint8Array(buf), bin = '';
    for (var i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
    return w.btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }
  function passkeyPost(url, fields) {
    var body = new URLSearchParams();
    Object.keys(fields).forEach(function (k) { body.append(k, fields[k]); });
    return fetch(url, {
      method: 'POST', credentials: 'same-origin', body: body,
      headers: { 'X-CSRF-TOKEN': meta('csrf-token'), Accept: 'application/json' }
    }).then(function (r) {
      return r.json().catch(function () { return { error: message('error') }; });
    });
  }
  function passkeyCredential(cred) {
    var r = cred.response;
    var out = {
      id: cred.id, rawId: toB64url(cred.rawId), type: cred.type,
      clientExtensionResults: cred.getClientExtensionResults ? cred.getClientExtensionResults() : {},
      response: { clientDataJSON: toB64url(r.clientDataJSON) }
    };
    if (cred.authenticatorAttachment) out.authenticatorAttachment = cred.authenticatorAttachment;
    if (r.attestationObject) {
      out.response.attestationObject = toB64url(r.attestationObject);
      if (r.getTransports) out.response.transports = r.getTransports();
    } else {
      out.response.authenticatorData = toB64url(r.authenticatorData);
      out.response.signature = toB64url(r.signature);
      if (r.userHandle) out.response.userHandle = toB64url(r.userHandle);
    }
    return JSON.stringify(out);
  }
  function passkeyFail(el, err, buttons) {
    clearBusy(buttons);
    var cancelled = err && (err.name === 'NotAllowedError' || err.name === 'AbortError');
    var text = (err && err.message && err.serverSide) ? err.message
      : el.getAttribute(cancelled ? 'data-msg-cancelled' : 'data-msg-unsupported') || message('error');
    w.AdminLTE.toast({ type: cancelled ? 'warning' : 'danger', message: text });
  }
  function serverError(text) {
    var err = new Error(text);
    err.serverSide = true;
    return err;
  }
  function passkeyOptions(json) {
    if (json.error) throw serverError(json.error);
    var pk = json.options.publicKey;
    pk.challenge = fromB64url(pk.challenge);
    if (pk.user) pk.user.id = fromB64url(pk.user.id);
    (pk.excludeCredentials || pk.allowCredentials || []).forEach(function (c) { c.id = fromB64url(c.id); });
    return pk;
  }
  function supportsPasskeys() {
    return !!(w.PublicKeyCredential && navigator.credentials && w.isSecureContext);
  }

  d.addEventListener('submit', function (e) {
    var form = e.target;
    var base = form && form.getAttribute && form.getAttribute('data-passkey-register');
    if (!base) return;
    e.preventDefault();
    var buttons = busyButtons(form, e);
    if (!supportsPasskeys()) { passkeyFail(form, null, buttons); return; }
    markBusy(buttons);
    passkeyPost(base + '/options', { code: form.elements.code.value })
      .then(function (json) { return navigator.credentials.create({ publicKey: passkeyOptions(json) }); })
      .then(function (cred) { return passkeyPost(base, { credential: passkeyCredential(cred), name: form.elements.name.value }); })
      .then(function (json) {
        if (json.error) throw serverError(json.error);
        w.location.assign(json.redirect);
      })
      .catch(function (err) { passkeyFail(form, err, buttons); });
  });

  d.addEventListener('click', function (e) {
    var btn = e.target && e.target.closest && e.target.closest('[data-passkey-login]');
    if (!btn) return;
    e.preventDefault();
    if (!supportsPasskeys()) { passkeyFail(btn, null, [btn]); return; }
    var url = btn.getAttribute('data-passkey-login');
    markBusy([btn]);
    passkeyPost(url + '/options', {})
      .then(function (json) { return navigator.credentials.get({ publicKey: passkeyOptions(json) }); })
      .then(function (cred) { return passkeyPost(url, { credential: passkeyCredential(cred) }); })
      .then(function (json) {
        if (json.error) throw serverError(json.error);
        w.location.assign(json.redirect);
      })
      .catch(function (err) { passkeyFail(btn, err, [btn]); });
  });

  function boot() { showFlashes(); initImages(); initCharts(); initTurnstile(); layoutMasonry(); }
  // <select data-autosubmit> submits its (boosted GET) form on change —
  // no inline on* handlers, which keeps the CSP clean.
  d.addEventListener('change', function (e) {
    var el = e.target;
    if (el && el.hasAttribute && el.hasAttribute('data-autosubmit') && el.form) el.form.requestSubmit();
  });
  // Filter bars submit only the filters that are set: empty fields are
  // disabled for the moment htmx (or the browser) reads the form, so URLs
  // stay short (?status=active, not ?q=&status=active&team=…). Capture phase
  // runs before htmx's own submit handler on the form.
  d.addEventListener('submit', function (e) {
    var form = e.target;
    if (!form || !form.classList || !form.classList.contains('filter-bar')) return;
    var off = [];
    Array.prototype.forEach.call(form.elements, function (el) {
      if (el.name && !el.disabled && el.value === '') { el.disabled = true; off.push(el); }
    });
    setTimeout(function () { off.forEach(function (el) { el.disabled = false; }); }, 0);
  }, true);

  // <select data-remote="/url">: AdminLTE's select-box with options fetched
  // as the user types (JSON {items: [{value, label}]}), for lists too long
  // to render (every team). The "any" option and the current choice stay;
  // requests are debounced and a newer one cancels the older.
  function remoteSelect(input) {
    var root = input.closest && input.closest('.select-box');
    var sel = root && root.querySelector('select[data-remote]');
    if (!sel || !sel._select) return;
    clearTimeout(sel._remoteTimer);
    sel._remoteTimer = setTimeout(function () { loadRemote(sel, input.value.trim()); }, 200);
  }

  function loadRemote(sel, q) {
    if (sel._remoteQuery === q) return;
    sel._remoteQuery = q;
    if (sel._remoteAbort) sel._remoteAbort.abort();
    var ctl = w.AbortController ? new AbortController() : null;
    sel._remoteAbort = ctl;
    var url = sel.getAttribute('data-remote') + '?q=' + encodeURIComponent(q);
    fetch(url, { credentials: 'same-origin', headers: { Accept: 'application/json' }, signal: ctl && ctl.signal })
      .then(function (r) { return r.ok ? r.json() : { items: [] }; })
      .then(function (data) {
        var keep = Array.prototype.filter.call(sel.options, function (o) { return o.value === '' || o.selected; });
        sel.innerHTML = '';
        keep.forEach(function (o) { sel.appendChild(o); });
        (data.items || []).forEach(function (item) {
          if (keep.some(function (o) { return o.value === item.value; })) return;
          sel.appendChild(new Option(item.label, item.value));
        });
        sel._select.refresh();
      })
      .catch(function () { /* aborted or offline: keep what is shown */ });
  }

  // Typing in the dropdown's search box, and opening it (its search box
  // gets focus), both load matches.
  d.addEventListener('input', function (e) { remoteSelect(e.target); });
  d.addEventListener('focusin', function (e) { remoteSelect(e.target); });

  if (d.readyState === 'loading') d.addEventListener('DOMContentLoaded', boot);
  else boot();
})(window, document);
