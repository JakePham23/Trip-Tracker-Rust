var TT_OCEAN_COLORS = ['#4f46e5', '#059669', '#d97706', '#e11d48', '#7c3aed', '#0891b2', '#2563eb', '#ea580c'];
var TT_SALON_COLORS = ['#1c5730', '#9e1956', '#824e00', '#6338ad', '#17538a', '#b52b1d', '#0e665c', '#486300'];
var __ttMapsRegistry = [];

function ttDayColor(dayIdx) {
  var p = document.documentElement.getAttribute('data-palette') || 'ocean';
  var list = p === 'salon' ? TT_SALON_COLORS : TT_OCEAN_COLORS;
  return list[Math.abs(dayIdx) % list.length];
}


function ttMakePinIcon(label, color) {
  return L.divIcon({
    className: 'tt-stop-pin-wrap',
    html: '<div class="tt-stop-pin" style="background:' + color + ';">' + ttEsc(label) + '</div>',
    iconSize: [28, 28],
    iconAnchor: [14, 14],
    popupAnchor: [0, -14]
  });
}

function ttHydrateMaps() {
  if (typeof L === 'undefined') return;
  if (L.Icon && L.Icon.Default) {
    L.Icon.Default.mergeOptions({
      iconUrl: '/vendor/leaflet/images/marker-icon.png',
      iconRetinaUrl: '/vendor/leaflet/images/marker-icon-2x.png',
      shadowUrl: '/vendor/leaflet/images/marker-shadow.png'
    });
  }

  document.querySelectorAll('[data-tt-map]').forEach(function (box) {
    if (box.dataset.ttMounted) return;
    var lat = parseFloat(box.getAttribute('data-lat') || '');
    var lng = parseFloat(box.getAttribute('data-lng') || '');
    var label = box.getAttribute('data-label') || 'Vị trí';
    if (isNaN(lat) || isNaN(lng)) return;
    box.dataset.ttMounted = '1';
    box.innerHTML =
      '<div class="tt-between" style="margin-bottom:8px;">' +
        '<strong>' + ttEsc(label) + '</strong>' +
        '<span class="tt-badge">' + lat.toFixed(4) + ', ' + lng.toFixed(4) + '</span>' +
      '</div>' +
      '<div class="tt-map-canvas" style="height:280px;"></div>' +
      '<div class="tt-row" style="margin-top:8px;font-size:0.84rem;">' +
        '<a href="https://www.openstreetmap.org/?mlat=' + lat + '&mlon=' + lng + '#map=15/' + lat + '/' + lng + '" target="_blank" rel="noopener">Mở trên OpenStreetMap ↗</a>' +
        '<a href="https://www.google.com/maps/search/?api=1&query=' + lat + ',' + lng + '" target="_blank" rel="noopener">Mở Google Maps ↗</a>' +
      '</div>';
    var canvas = box.querySelector('.tt-map-canvas');
    var map = L.map(canvas, { scrollWheelZoom: false }).setView([lat, lng], 14);
    L.tileLayer('https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png', {
      maxZoom: 19,
      attribution: '&copy; OpenStreetMap contributors'
    }).addTo(map);
    var marker = L.marker([lat, lng], { icon: ttMakePinIcon('1', ttDayColor(0)) }).addTo(map);
    marker.bindPopup('<strong>' + ttEsc(label) + '</strong><br><small>' + lat.toFixed(5) + ', ' + lng.toFixed(5) + '</small>').openPopup();
    setTimeout(function () { map.invalidateSize(); }, 150);
  });

  document.querySelectorAll('[data-tt-trip-map]').forEach(function (box) {
    if (box.dataset.ttMounted) return;
    var dataEl = box.querySelector('script.tt-map-data');
    if (!dataEl) return;
    var payload = {};
    try { payload = JSON.parse(dataEl.textContent || '{}'); } catch (_) { return; }
    var items = Array.isArray(payload.items) ? payload.items.filter(function (it) {
      return typeof it.lat === 'number' && typeof it.lng === 'number' && isFinite(it.lat) && isFinite(it.lng);
    }) : [];
    if (items.length === 0) return;
    box.dataset.ttMounted = '1';

    var drawRoutes = !!payload.drawRoutes;
    var title = payload.title || 'Bản đồ hành trình';
    var dayGroups = [];
    var seenDays = {};
    items.forEach(function (it) {
      var key = String(it.dayIndex || 0);
      if (!seenDays[key]) {
        seenDays[key] = true;
        dayGroups.push({ dayIndex: it.dayIndex || 0, dayLabel: it.dayLabel || ('Nhóm ' + ((it.dayIndex || 0) + 1)) });
      }
    });

    var pillsHtml = dayGroups.length > 1
      ? '<div class="tt-day-pills">' +
          '<button type="button" class="tt-day-pill active" data-day="all">Tất cả (' + items.length + ')</button>' +
          dayGroups.map(function (g) {
            return '<button type="button" class="tt-day-pill" data-day="' + g.dayIndex + '">' +
              '<span style="width:8px;height:8px;border-radius:999px;background:' + ttDayColor(g.dayIndex) + ';display:inline-block;"></span>' +
              ttEsc(g.dayLabel) + '</button>';
          }).join('') +
        '</div>'
      : '';

    box.innerHTML =
      '<div class="tt-map-toolbar">' +
        '<strong>' + ttEsc(title) + ' (' + items.length + ' điểm)</strong>' +
        pillsHtml +
      '</div>' +
      '<div class="tt-map-canvas"></div>';

    var canvas = box.querySelector('.tt-map-canvas');
    var map = L.map(canvas, { scrollWheelZoom: false }).setView([items[0].lat, items[0].lng], 12);
    L.tileLayer('https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png', {
      maxZoom: 19,
      attribution: '&copy; OpenStreetMap contributors'
    }).addTo(map);

    var layerGroup = L.layerGroup().addTo(map);
    var markerById = {};

    function renderLayer(filterDay) {
      layerGroup.clearLayers();
      markerById = {};
      var filtered = filterDay === 'all'
        ? items
        : items.filter(function (it) { return String(it.dayIndex || 0) === String(filterDay); });
      var bounds = [];
      var byDay = {};

      filtered.forEach(function (it) {
        var color = ttDayColor(it.dayIndex || 0);
        var pinText = it.badge || String(it.order || '•');
        var m = L.marker([it.lat, it.lng], { icon: ttMakePinIcon(pinText, color) }).addTo(layerGroup);
        var linkHtml = it.href
          ? '<div style="margin-top:6px;"><a href="' + ttEsc(it.href) + '">Xem chi tiết →</a></div>'
          : '';
        var metaHtml = it.meta ? '<div style="color:#475569;font-size:12px;margin-top:2px;">' + ttEsc(it.meta) + '</div>' : '';
        m.bindPopup(
          '<div style="min-width:170px;">' +
            '<div style="font-size:11px;font-weight:700;color:' + color + ';">' + ttEsc(it.dayLabel || '') + '</div>' +
            '<strong>' + ttEsc(it.name) + '</strong>' +
            metaHtml +
            linkHtml +
            '<div style="margin-top:4px;font-size:12px;"><a href="https://www.google.com/maps/search/?api=1&query=' + it.lat + ',' + it.lng + '" target="_blank" rel="noopener">Google Maps ↗</a></div>' +
          '</div>'
        );
        if (it.id) {
          markerById[it.id] = { marker: m, lat: it.lat, lng: it.lng };
          m.on('click', function () {
            if (window.ttHighlightStopCard) window.ttHighlightStopCard(it.id, true);
          });
        }
        bounds.push([it.lat, it.lng]);
        var dk = String(it.dayIndex || 0);
        if (!byDay[dk]) byDay[dk] = [];
        byDay[dk].push([it.lat, it.lng]);
      });

      if (drawRoutes) {
        Object.keys(byDay).forEach(function (dk) {
          var pts = byDay[dk];
          if (pts.length >= 2) {
            L.polyline(pts, { color: ttDayColor(parseInt(dk, 10) || 0), weight: 3.5, opacity: 0.85 }).addTo(layerGroup);
          }
        });
      }

      if (bounds.length === 1) {
        map.setView(bounds[0], 14);
      } else if (bounds.length > 1) {
        map.fitBounds(bounds, { padding: [36, 36], maxZoom: 15 });
      }
    }

    renderLayer('all');
    __ttMapsRegistry.push({
      map: map,
      setDayFilter: function (dayKey) {
        box.querySelectorAll('.tt-day-pill').forEach(function (b) {
          b.classList.toggle('active', (b.getAttribute('data-day') || 'all') === String(dayKey));
        });
        renderLayer(dayKey);
      },
      focus: function (id) {
        var hit = markerById[id];
        if (!hit) {
          box.querySelectorAll('.tt-day-pill').forEach(function (b) {
            b.classList.toggle('active', (b.getAttribute('data-day') || 'all') === 'all');
          });
          renderLayer('all');
          hit = markerById[id];
        }
        if (hit) {
          map.flyTo([hit.lat, hit.lng], 15, { duration: 0.45 });
          hit.marker.openPopup();
        }
      }
    });

    box.querySelectorAll('.tt-day-pill').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var dk = btn.getAttribute('data-day') || 'all';
        if (document.querySelector('.tt-day-tab[data-day-filter]')) {
          window.ttFilterTripDay(dk);
        } else {
          box.querySelectorAll('.tt-day-pill').forEach(function (b) { b.classList.remove('active'); });
          btn.classList.add('active');
          renderLayer(dk);
        }
      });
    });

    setTimeout(function () { map.invalidateSize(); }, 150);
  });
}

window.ttHighlightStopCard = function (id, scrollIntoView) {
  document.querySelectorAll('.tt-stop-card.is-active').forEach(function (el) {
    el.classList.remove('is-active');
  });
  var card = document.querySelector('.tt-stop-card[data-stop-id="' + id + '"]');
  if (card) {
    card.classList.add('is-active');
    if (scrollIntoView) {
      card.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
    }
  }
};

window.__ttActiveDayFilter = 'all';

window.ttFilterTripDay = function (dayKey) {
  var key = String(dayKey || 'all');
  window.__ttActiveDayFilter = key;
  document.querySelectorAll('.tt-day-tab[data-day-filter]').forEach(function (btn) {
    btn.classList.toggle('active', btn.getAttribute('data-day-filter') === key);
  });
  document.querySelectorAll('.tt-day-section[data-day-index]').forEach(function (sec) {
    sec.style.display = (key === 'all' || sec.getAttribute('data-day-index') === key) ? '' : 'none';
  });
  document.querySelectorAll('#tt-sheet-view tbody[data-sheet-day-index]').forEach(function (tb) {
    tb.style.display = (key === 'all' || tb.getAttribute('data-sheet-day-index') === key) ? '' : 'none';
  });
  __ttMapsRegistry.forEach(function (entry) {
    if (entry.setDayFilter) entry.setDayFilter(key);
  });
  if (window.ttMotion) window.ttMotion.animateDayFilter();
};

function ttIsDesktopSheetViewport() {
  return window.innerWidth >= 1024;
}

window.ttSetTripViewMode = function (mode, opts) {
  var requested = mode === 'sheet' ? 'sheet' : 'cards';
  var isDesktop = ttIsDesktopSheetViewport();
  var next = (requested === 'sheet' && isDesktop) ? 'sheet' : 'cards';
  var ws = document.getElementById('tt-trip-workspace');
  if (!ws) return;
  ws.setAttribute('data-trip-view', next);
  document.querySelectorAll('[data-trip-view-btn]').forEach(function (btn) {
    var active = btn.getAttribute('data-trip-view-btn') === next;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-selected', active ? 'true' : 'false');
  });
  if (!(opts && opts.skipSave) && isDesktop) {
    try { localStorage.setItem('tt:trip-view', next); } catch (_) {}
  }
  if (!(opts && opts.skipUrl) && isDesktop && window.history && window.history.replaceState) {
    try {
      var url = new URL(window.location.href);
      if (next === 'sheet') url.searchParams.set('view', 'sheet');
      else url.searchParams.delete('view');
      window.history.replaceState(null, '', url.toString());
    } catch (_) {}
  }
  if (next === 'cards') {
    setTimeout(function () {
      __ttMapsRegistry.forEach(function (entry) {
        if (entry.map && entry.map.invalidateSize) entry.map.invalidateSize();
      });
    }, 60);
  } else if (window.ttMotion && window.ttMotion.animateSheetView) {
    window.ttMotion.animateSheetView();
  }
};

function ttInitTripViewMode() {
  var ws = document.getElementById('tt-trip-workspace');
  if (!ws) return;

  function syncViewportView() {
    if (!ttIsDesktopSheetViewport()) {
      window.ttSetTripViewMode('cards', { skipSave: true, skipUrl: true });
      return;
    }
    var param = '';
    try { param = new URLSearchParams(window.location.search).get('view') || ''; } catch (_) {}
    if (param === 'sheet') {
      window.ttSetTripViewMode('sheet', { skipUrl: true });
      return;
    }
    if (param === 'cards') {
      window.ttSetTripViewMode('cards', { skipUrl: true });
      return;
    }
    var saved = '';
    try { saved = localStorage.getItem('tt:trip-view') || ''; } catch (_) {}
    if (saved === 'sheet') {
      window.ttSetTripViewMode('sheet', { skipUrl: true, skipSave: true });
    } else {
      window.ttSetTripViewMode('cards', { skipUrl: true, skipSave: true });
    }
  }

  syncViewportView();
  if (window.matchMedia) {
    var mq = window.matchMedia('(min-width: 1024px)');
    if (mq.addEventListener) mq.addEventListener('change', syncViewportView);
    else if (mq.addListener) mq.addListener(syncViewportView);
  }
}

window.ttSetTripMobileTab = function (mode) {
  var next = mode === 'map' ? 'map' : 'list';
  document.querySelectorAll('.tt-trip-split').forEach(function (el) {
    el.setAttribute('data-mobile-tab', next);
  });
  document.querySelectorAll('.tt-mobile-mode-btn[data-mobile-mode]').forEach(function (btn) {
    btn.classList.toggle('active', btn.getAttribute('data-mobile-mode') === next);
  });
  if (window.ttMotion) window.ttMotion.animateMobileTab(next);
  if (next === 'map') {
    setTimeout(function () {
      __ttMapsRegistry.forEach(function (entry) {
        if (entry.map && entry.map.invalidateSize) entry.map.invalidateSize();
      });
    }, 60);
  }
};

window.ttFocusMapStop = function (id, switchToMapOnMobile) {
  window.ttHighlightStopCard(id, false);
  var ws = document.getElementById('tt-trip-workspace');
  if (ttIsDesktopSheetViewport() && ws && ws.getAttribute('data-trip-view') === 'sheet') return;
  if (switchToMapOnMobile && window.innerWidth < 1024) {
    window.ttSetTripMobileTab('map');
  }
  setTimeout(function () {
    __ttMapsRegistry.forEach(function (entry) { entry.focus(id); });
  }, switchToMapOnMobile && window.innerWidth < 1024 ? 90 : 0);
};
