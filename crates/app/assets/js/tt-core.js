function ttToast(msg, isError) {
  var el = document.getElementById('tt-toast');
  if (!el) return;
  el.textContent = msg;
  el.style.background = isError ? 'var(--danger)' : 'var(--text)';
  el.style.color = isError ? '#ffffff' : 'var(--bg)';
  el.style.display = 'block';
  clearTimeout(window.__ttToastTimer);
  window.__ttToastTimer = setTimeout(function () { el.style.display = 'none'; }, 3400);
}

function ttSyncLabels() {
  var t = document.documentElement.getAttribute('data-theme') || 'light';
  var p = document.documentElement.getAttribute('data-palette') || 'ocean';
  var tTxt = t === 'dark' ? 'Tối' : 'Sáng';
  var pTxt = p === 'salon' ? 'Salon' : 'Ocean';
  var tl = document.getElementById('tt-theme-label');
  var pl = document.getElementById('tt-palette-label');
  var tlm = document.getElementById('tt-theme-label-mob');
  var plm = document.getElementById('tt-palette-label-mob');
  if (tl) tl.textContent = tTxt;
  if (pl) pl.textContent = pTxt;
  if (tlm) tlm.textContent = tTxt;
  if (plm) plm.textContent = pTxt;
}

function ttToggleMobileMenu() {
  var pop = document.getElementById('tt-mobile-popover');
  var btn = document.getElementById('tt-mobile-menu-btn');
  if (!pop) return;
  var open = !pop.classList.contains('is-open');
  pop.classList.toggle('is-open', open);
  if (btn) btn.setAttribute('aria-expanded', open ? 'true' : 'false');
  if (open && window.ttMotion) window.ttMotion.animateMobilePopover(pop);
}

document.addEventListener('click', function (e) {
  var pop = document.getElementById('tt-mobile-popover');
  var btn = document.getElementById('tt-mobile-menu-btn');
  if (pop && pop.classList.contains('is-open') && !pop.contains(e.target) && btn && !btn.contains(e.target)) {
    pop.classList.remove('is-open');
    btn.setAttribute('aria-expanded', 'false');
  }
});

function ttToggleTheme() {
  var cur = document.documentElement.getAttribute('data-theme') || 'light';
  var next = cur === 'dark' ? 'light' : 'dark';
  document.documentElement.setAttribute('data-theme', next);
  try { localStorage.setItem('tt:theme', next); } catch (_) {}
  ttSyncLabels();
}

function ttTogglePalette() {
  var cur = document.documentElement.getAttribute('data-palette') || 'ocean';
  var next = cur === 'salon' ? 'ocean' : 'salon';
  document.documentElement.setAttribute('data-palette', next);
  try { localStorage.setItem('tt:palette', next); } catch (_) {}
  ttSyncLabels();
}

async function ttApi(url, options) {
  var opts = Object.assign({ credentials: 'same-origin', headers: {} }, options || {});
  if (opts.body && typeof opts.body === 'object' && !(opts.body instanceof FormData)) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(opts.body);
  }
  var res = await fetch(url, opts);
  var text = await res.text();
  var data = {};
  try { data = text ? JSON.parse(text) : {}; } catch (_) { data = { raw: text }; }
  if (!res.ok) {
    var msg = (data && data.error && data.error.message) || data.message || ('Lỗi ' + res.status);
    var err = new Error(msg);
    err.status = res.status;
    err.code = (data && data.error && data.error.code) || '';
    throw err;
  }
  return data;
}


function ttEsc(s) {
  return String(s == null ? '' : s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function ttInitEditors() {
  document.querySelectorAll('[data-tt-editor]').forEach(function (wrap) {
    var ta = wrap.querySelector('textarea');
    if (!ta) return;
    wrap.querySelectorAll('[data-md]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var syntax = btn.getAttribute('data-md') || '';
        var start = ta.selectionStart || 0;
        var end = ta.selectionEnd || 0;
        var sel = ta.value.slice(start, end) || 'nội dung';
        var insert = syntax.replace('{text}', sel);
        ta.setRangeText(insert, start, end, 'end');
        ta.focus();
      });
    });
  });
}

window.ttNativeBridge = (function () {
  function post(action, payload) {
    try {
      if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.ttNative) {
        window.webkit.messageHandlers.ttNative.postMessage(Object.assign({ action: action }, payload || {}));
        return true;
      }
    } catch (_) {}
    return false;
  }

  var isIOSApp = !!(
    (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.ttNative) ||
    (navigator.userAgent && navigator.userAgent.indexOf('TripTrackerIOS') !== -1)
  );

  function initIOSBridge() {
    if (!isIOSApp) return;
    document.documentElement.classList.add('tt-ios-app');
    var serverBtn = document.getElementById('tt-ios-server-btn');
    if (serverBtn) serverBtn.style.display = 'flex';

    if (typeof EventSource !== 'undefined' && !window.__ttIosSseBound) {
      window.__ttIosSseBound = true;
      try {
        var es = new EventSource('/api/notifications/stream');
        es.addEventListener('notification', function (ev) {
          try {
            var data = JSON.parse(ev.data || '{}');
            if (data && data.title) {
              post('localNotification', {
                title: String(data.title),
                body: String(data.body || ''),
                url: String(data.url || '/trips')
              });
            }
          } catch (_) {}
        });
      } catch (_) {}
    }
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initIOSBridge);
  } else {
    initIOSBridge();
  }

  return {
    isIOSApp: isIOSApp,
    haptic: function (style) { return post('haptic', { style: style || 'light' }); },
    share: function (title, url) { return post('share', { title: title || 'TripTracker', url: url || window.location.href }); },
    notifyLocal: function (title, body, url) { return post('localNotification', { title: title, body: body, url: url || '/trips' }); },
    openServerSettings: function () { return post('openServerSettings', {}); }
  };
})();

window.ttMotion = (function () {
  var __mm = null;
  var __pagehideBound = false;

  function canAnimate() {
    return typeof window.gsap !== 'undefined' &&
      !(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  }

  function cleanup() {
    if (__mm) {
      try { __mm.revert(); } catch (_) {}
      __mm = null;
    }
  }

  function init() {
    if (typeof window.gsap === 'undefined') return;
    if (typeof window.ScrollTrigger !== 'undefined') {
      window.gsap.registerPlugin(window.ScrollTrigger);
    }
    cleanup();
    __mm = window.gsap.matchMedia();
    __mm.add('(prefers-reduced-motion: no-preference)', function () {
      var ctx = window.gsap.context(function () {
        // Layer 1: Hero / KPI / Day Tabs entrance timeline
        var heroes = Array.prototype.slice.call(document.querySelectorAll('.tt-hero, .tt-trip-hero'));
        var metrics = Array.prototype.slice.call(document.querySelectorAll('.tt-hero-metrics > div'));
        var dayTabs = Array.prototype.slice.call(document.querySelectorAll('.tt-day-tab'));
        if (heroes.length || metrics.length || dayTabs.length) {
          var tl = window.gsap.timeline({ defaults: { ease: 'power2.out' } });
          if (heroes.length) {
            tl.from(heroes, { y: 12, opacity: 0, duration: 0.35, clearProps: 'transform,opacity' });
          }
          if (metrics.length) {
            tl.from(
              metrics,
              { y: 10, opacity: 0, duration: 0.3, stagger: 0.04, clearProps: 'transform,opacity' },
              heroes.length ? '-=0.18' : 0
            );
          }
          if (dayTabs.length) {
            tl.from(
              dayTabs,
              { y: 8, opacity: 0, duration: 0.24, stagger: 0.03, clearProps: 'transform,opacity' },
              '-=0.14'
            );
          }
        }

        // Layer 2: ScrollTrigger.batch card reveals
        if (typeof window.ScrollTrigger !== 'undefined') {
          var cards = Array.prototype.slice.call(document.querySelectorAll('.tt-grid .tt-card, .tt-day-card'));
          if (cards.length) {
            window.ScrollTrigger.batch(cards, {
              start: 'top 92%',
              once: true,
              onEnter: function (batch) {
                window.gsap.fromTo(
                  batch,
                  { y: 16, opacity: 0 },
                  {
                    y: 0,
                    opacity: 1,
                    duration: 0.34,
                    stagger: 0.05,
                    ease: 'power2.out',
                    overwrite: 'auto',
                    clearProps: 'transform,opacity'
                  }
                );
              }
            });
          }
        }
      }, document.body);

      return function () { ctx.revert(); };
    });

    if (!__pagehideBound) {
      __pagehideBound = true;
      window.addEventListener('pagehide', cleanup);
    }
  }

  function animateModalOpen(root) {
    if (!canAnimate() || !root) return;
    var dialog = root.querySelector('.tt-modal-dialog');
    window.gsap.fromTo(
      root,
      { opacity: 0 },
      { opacity: 1, duration: 0.18, ease: 'power2.out', clearProps: 'opacity' }
    );
    if (dialog) {
      var isMob = window.innerWidth < 640;
      window.gsap.fromTo(
        dialog,
        { y: isMob ? 32 : 18, scale: isMob ? 1 : 0.98, opacity: 0 },
        { y: 0, scale: 1, opacity: 1, duration: 0.24, ease: 'power2.out', clearProps: 'transform,opacity' }
      );
    }
  }

  function animateModalClose(root, onDone) {
    if (!canAnimate() || !root) {
      onDone();
      return;
    }
    var dialog = root.querySelector('.tt-modal-dialog');
    var isMob = window.innerWidth < 640;
    if (dialog) {
      window.gsap.to(dialog, {
        y: isMob ? 28 : 12,
        opacity: 0,
        duration: 0.16,
        ease: 'power2.in'
      });
    }
    window.gsap.to(root, {
      opacity: 0,
      duration: 0.16,
      ease: 'power2.in',
      onComplete: function () {
        root.style.opacity = '';
        onDone();
      }
    });
  }

  function animateDayFilter() {
    if (!canAnimate()) return;
    var visibleCards = [];
    document.querySelectorAll('.tt-day-section[data-day-index]').forEach(function (sec) {
      if (sec.style.display === 'none') return;
      sec.querySelectorAll('.tt-stop-card').forEach(function (c) {
        if (visibleCards.length < 12) visibleCards.push(c);
      });
    });
    if (!visibleCards.length) return;
    window.gsap.fromTo(
      visibleCards,
      { y: 10, opacity: 0 },
      {
        y: 0,
        opacity: 1,
        duration: 0.22,
        stagger: 0.025,
        ease: 'power2.out',
        overwrite: 'auto',
        clearProps: 'transform,opacity'
      }
    );
  }

  function animateMobileTab(mode) {
    if (!canAnimate()) return;
    var selector = mode === 'map' ? '.tt-trip-map-col' : '.tt-trip-list-col';
    var panel = document.querySelector(selector);
    if (!panel) return;
    window.gsap.fromTo(
      panel,
      { opacity: 0 },
      { opacity: 1, duration: 0.18, ease: 'power2.out', clearProps: 'opacity' }
    );
  }

  function animateMobilePopover(pop) {
    if (!canAnimate() || !pop) return;
    window.gsap.fromTo(
      pop,
      { y: -8, scale: 0.97, opacity: 0 },
      { y: 0, scale: 1, opacity: 1, duration: 0.18, ease: 'power2.out', clearProps: 'transform,opacity' }
    );
  }

  function animateSheetView() {
    if (!canAnimate()) return;
    var sheet = document.getElementById('tt-sheet-view');
    if (!sheet) return;
    window.gsap.fromTo(
      sheet,
      { opacity: 0 },
      { opacity: 1, duration: 0.18, ease: 'power2.out', clearProps: 'opacity' }
    );
  }

  return {
    init: init,
    cleanup: cleanup,
    animateModalOpen: animateModalOpen,
    animateModalClose: animateModalClose,
    animateDayFilter: animateDayFilter,
    animateMobileTab: animateMobileTab,
    animateMobilePopover: animateMobilePopover,
    animateSheetView: animateSheetView
  };
})();

var __tt3dLoadPromise = null;
function ttLoadScriptOnce(src) {
  return new Promise(function (resolve, reject) {
    var s = document.createElement('script');
    s.src = src;
    s.async = false;
    s.onload = function () { resolve(); };
    s.onerror = function () { reject(new Error('Failed to load ' + src)); };
    document.head.appendChild(s);
  });
}

window.ttOpen3D = function (btn) {
  var dataEl = document.getElementById('tt-stops-data');
  var ws = document.getElementById('tt-trip-workspace');
  var tripName = (ws && ws.getAttribute('data-trip-name')) || document.title || 'Hành trình';
  var stops = [];
  if (dataEl && dataEl.textContent) {
    try {
      var parsed = JSON.parse(dataEl.textContent);
      stops = Array.isArray(parsed) ? parsed : (parsed.stops || []);
    } catch (_) {}
  }
  if (!__tt3dLoadPromise) {
    __tt3dLoadPromise = ttLoadScriptOnce('/vendor/tt3d/ribbon-engine.min.js')
      .then(function () { return ttLoadScriptOnce('/vendor/tt3d/showcase.js'); })
      .catch(function (err) {
        __tt3dLoadPromise = null;
        throw err;
      });
  }
  __tt3dLoadPromise.then(function () {
    if (window.TTShowcase && typeof window.TTShowcase.open === 'function') {
      window.TTShowcase.open({ tripName: tripName, stops: stops, triggerEl: btn || null });
    }
  }).catch(function () {
    ttToast('Không tải được chế độ 3D', 'error');
  });
};

document.addEventListener('DOMContentLoaded', function () {
  ttSyncLabels();
  ttHydrateMaps();
  ttInitEditors();
  ttInitTripViewMode();
  window.ttMotion.init();
});


window.TT = window.TT || {};
(function (TT) {
  var _widgetRegistry = {};

  function parsePageCtx() {
    var el = document.getElementById("tt-page-ctx");
    if (!el) return {};
    try {
      return JSON.parse(el.textContent || "{}");
    } catch (_) {
      return {};
    }
  }

  function sseConnect(url, handlers) {
    if (typeof EventSource === "undefined") return null;
    var es = new EventSource(url, { withCredentials: true });
    if (handlers && typeof handlers === "object") {
      Object.keys(handlers).forEach(function (evName) {
        if (typeof handlers[evName] === "function") {
          es.addEventListener(evName, handlers[evName]);
        }
      });
    }
    return es;
  }

  function registerWidget(name, initFn) {
    if (name && typeof initFn === "function") {
      _widgetRegistry[name] = initFn;
    }
  }

  function mountWidgets(root) {
    var scope = root || document;
    var ctx = parsePageCtx();
    scope.querySelectorAll("[data-tt-widget]").forEach(function (el) {
      if (el.dataset.ttWidgetMounted === "1") return;
      var name = el.getAttribute("data-tt-widget") || "";
      var fn = _widgetRegistry[name];
      if (typeof fn === "function") {
        el.dataset.ttWidgetMounted = "1";
        try {
          fn(el, ctx);
        } catch (err) {
          if (typeof console !== "undefined" && console.error) {
            console.error("[TT widget error]", name, err);
          }
        }
      }
    });
  }

  TT.api = ttApi;
  TT.esc = ttEsc;
  TT.toast = ttToast;
  TT.modal = TT.modal || {
    openStop: function (id) { if (window.ttOpenStopModal) window.ttOpenStopModal(id); },
    closeStop: function () { if (window.ttCloseStopModal) window.ttCloseStopModal(); }
  };
  TT.theme = {
    toggle: ttToggleTheme,
    togglePalette: ttTogglePalette,
    syncLabels: ttSyncLabels,
    current: function () {
      return {
        theme: document.documentElement.getAttribute("data-theme") || "light",
        palette: document.documentElement.getAttribute("data-palette") || "ocean"
      };
    }
  };
  TT.sse = { connect: sseConnect };
  TT.registerWidget = registerWidget;
  TT.mountWidgets = mountWidgets;
  TT.getPageCtx = parsePageCtx;
  TT.purgePrivateCaches = ttPurgePrivateCaches;
})(window.TT);

async function ttPurgePrivateCaches() {
  try {
    if ('serviceWorker' in navigator && navigator.serviceWorker.controller) {
      navigator.serviceWorker.controller.postMessage({ type: 'TT_LOGOUT_PURGE' });
    }
  } catch (_) {}
  try {
    if ('caches' in window) {
      var keys = await caches.keys();
      await Promise.all(
        keys
          .filter(function (k) {
            return k.indexOf('tt-private-') === 0 || k.indexOf('trip-tracker-runtime-') === 0;
          })
          .map(function (k) { return caches.delete(k); })
      );
    }
  } catch (_) {}
  try {
    if (typeof localStorage !== 'undefined') {
      var toRemove = [];
      for (var i = 0; i < localStorage.length; i++) {
        var key = localStorage.key(i);
        if (key && (key.indexOf('tt:session') === 0 || key.indexOf('tt:user') === 0)) {
          toRemove.push(key);
        }
      }
      toRemove.forEach(function (k) { localStorage.removeItem(k); });
    }
  } catch (_) {}
}
window.ttPurgePrivateCaches = ttPurgePrivateCaches;

document.addEventListener("DOMContentLoaded", function () {
  if (window.TT && typeof window.TT.mountWidgets === "function") {
    window.TT.mountWidgets(document);
  }
  if ('serviceWorker' in navigator && window.isSecureContext) {
    navigator.serviceWorker.register('/sw.js', { scope: '/' }).catch(function () {});
  }
});
