(function () {
  'use strict';

  var MAX_CHERRY_PICK = 20;

  function apiCall(url, opts) {
    if (window.TT && typeof window.TT.api === 'function') return window.TT.api(url, opts);
    if (typeof window.ttApi === 'function') return window.ttApi(url, opts);
    return fetch(url, Object.assign({ credentials: 'same-origin', headers: {} }, opts || {})).then(function (res) {
      return res.text().then(function (txt) {
        var data = {};
        try { data = txt ? JSON.parse(txt) : {}; } catch (_) { data = { raw: txt }; }
        if (!res.ok) {
          var msg = (data && data.error && data.error.message) || data.message || ('Lỗi ' + res.status);
          var err = new Error(msg);
          err.status = res.status;
          throw err;
        }
        return data;
      });
    });
  }

  function toast(msg, isErr) {
    if (window.TT && typeof window.TT.toast === 'function') return window.TT.toast(msg, isErr);
    if (typeof window.ttToast === 'function') return window.ttToast(msg, isErr);
  }

  function esc(s) {
    if (window.TT && typeof window.TT.esc === 'function') return window.TT.esc(s);
    if (typeof window.ttEsc === 'function') return window.ttEsc(s);
    return String(s == null ? '' : s)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function formatVnd(n) {
    if (n == null) return 'Ẩn chi phí';
    var num = Number(n);
    var sign = num < 0 ? '-' : '';
    var abs = Math.abs(Math.round(num));
    return sign + abs.toString().replace(/\B(?=(\d{3})+(?!\d))/g, '.') + ' đ';
  }

  function redirectLogin() {
    var next = window.location.pathname + window.location.search;
    window.location.href = '/login?next=' + encodeURIComponent(next);
  }

  function init() {
    var root = document.getElementById('tt-compare-widget');
    if (!root) return;

    var tripA = root.getAttribute('data-trip-a') || '';
    var tripB = root.getAttribute('data-trip-b') || '';
    var selA = document.getElementById('trip-a');
    var selB = document.getElementById('trip-b');
    if (!tripA && selA) tripA = selA.value || '';
    if (!tripB && selB) tripB = selB.value || '';

    var ids = [];
    if (tripA) ids.push(tripA);
    if (tripB && tripB !== tripA) ids.push(tripB);
    if (ids.length === 0) return;

    var state = {
      data: null,
      selectedStops: {},
      mode: 'create_trip',
      targetTripId: '',
      loading: true,
      error: null
    };

    function load() {
      state.loading = true;
      render();
      apiCall('/api/trips/compare?tripIds=' + encodeURIComponent(ids.join(','))).then(function (res) {
        state.data = res;
        var userTrips = (res && res.userTrips) || [];
        if (userTrips.length > 0 && !state.targetTripId) {
          state.targetTripId = userTrips[0].id;
        }
        state.loading = false;
        state.error = null;
        render();
      }).catch(function (err) {
        state.loading = false;
        state.error = err && err.message ? err.message : 'Không thể tải phân tích so sánh.';
        render();
      });
    }

    function selectedCount() {
      return Object.keys(state.selectedStops).length;
    }

    function render() {
      if (state.loading) {
        root.innerHTML = '<div class="tt-muted">Đang phân tích chi tiết đối chiếu...</div>';
        return;
      }
      if (state.error) {
        root.innerHTML = '<div class="tt-muted" style="color:var(--danger,#dc2626);">' + esc(state.error) + '</div>';
        return;
      }

      var data = state.data || {};
      var comp = data.comparison || {};
      var trips = comp.trips || [];
      var dayRows = comp.dayRows || [];
      var userTrips = data.userTrips || [];
      var jaccardPct = Math.round((Number(comp.jaccardScore || 0)) * 100);

      var kpiHtml = '<div class="tt-between" style="margin-bottom:12px;flex-wrap:wrap;gap:8px;">' +
        '<div><strong style="font-size:1.05rem;">Phân tích đối chiếu &amp; Chọn lọc điểm dừng</strong>' +
          '<div class="tt-row tt-tabular" style="gap:6px;margin-top:6px;">' +
            '<span class="tt-badge tt-badge-primary">Tương đồng Jaccard: ' + esc(jaccardPct) + '%</span>' +
            '<span class="tt-badge">Điểm chung: ' + esc(comp.sharedStopCount || 0) + '</span>' +
            '<span class="tt-badge">Điểm riêng: ' + esc(comp.uniqueStopCount || 0) + '</span>' +
          '</div></div>' +
      '</div>';

      var cardsHtml = '<div class="tt-grid-2" style="margin-bottom:14px;">' + trips.map(function (t) {
        var b = t.budget || {};
        var k = t.kpis || {};
        var deltaTxt = b.deltaVnd != null
          ? (' (' + (b.deltaVnd > 0 ? '+' : '') + formatVnd(b.deltaVnd) + (b.deltaPct != null ? ', ' + (b.deltaPct > 0 ? '+' : '') + b.deltaPct + '%' : '') + ')')
          : '';
        return '<div class="tt-card" style="padding:10px;">' +
          '<div class="tt-between" style="gap:8px;margin-bottom:6px;">' +
            '<strong>' + esc(t.title) + '</strong>' +
            '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-fork-trip="' + esc(t.id) + '" data-fork-title="' + esc(t.title) + '">Nhân bản lịch trình</button>' +
          '</div>' +
          '<div class="tt-row tt-tabular" style="gap:6px;flex-wrap:wrap;">' +
            '<span class="tt-badge">' + esc(k.paceLabelVi || 'Cân bằng') + ' (' + esc(k.stopsPerDay || 0) + ' điểm/ngày)</span>' +
            '<span class="tt-badge">Ngân sách: ' + esc(formatVnd(b.totalEstimatedVnd)) + esc(deltaTxt) + '</span>' +
          '</div>' +
        '</div>';
      }).join('') + '</div>';

      var daysHtml = '<div class="tt-stack" style="gap:10px;margin-bottom:14px;">' + dayRows.map(function (dr) {
        var cols = dr.columns || [];
        return '<div class="tt-card" style="padding:10px;">' +
          '<div class="tt-between" style="margin-bottom:8px;">' +
            '<strong>Ngày ' + esc(dr.dayNumber) + '</strong>' +
            '<span class="tt-badge">' + esc(dr.sharedCountInDay || 0) + ' điểm trùng trong ngày</span>' +
          '</div>' +
          '<div class="tt-grid-2">' + cols.map(function (col) {
            var stops = col.stops || [];
            return '<div>' +
              (col.theme ? '<div class="tt-muted" style="font-size:0.82rem;margin-bottom:6px;">' + esc(col.theme) + '</div>' : '') +
              (stops.length === 0 ? '<div class="tt-muted" style="font-size:0.82rem;">Không có điểm dừng</div>' :
                '<div class="tt-stack" style="gap:6px;">' + stops.map(function (st) {
                  var key = st.tripId + ':' + st.stopId;
                  var checked = Boolean(state.selectedStops[key]);
                  return '<label class="tt-row" style="gap:8px;align-items:flex-start;padding:6px 8px;border:1px solid var(--border);border-radius:8px;cursor:pointer;">' +
                    '<input type="checkbox" data-cp-key="' + esc(key) + '" data-cp-trip="' + esc(st.tripId) + '" data-cp-day="' + esc(dr.dayNumber) + '"' + (checked ? ' checked' : '') + '>' +
                    '<div style="flex:1;min-width:0;">' +
                      '<div class="tt-row" style="gap:6px;flex-wrap:wrap;">' +
                        '<strong>' + esc(st.name) + '</strong>' +
                        (st.isShared ? '<span class="tt-badge tt-badge-primary">Điểm chung</span>' : '') +
                        (st.timeSlotMismatchLabelVi ? '<span class="tt-badge" style="color:var(--accent,#d97706);">' + esc(st.timeSlotMismatchLabelVi) + '</span>' : '') +
                      '</div>' +
                      '<div class="tt-muted tt-tabular" style="font-size:0.78rem;">' +
                        esc(st.startTime || '') + (st.durationMin ? ' (' + esc(st.durationMin) + ' phút)' : '') +
                        (st.estimatedCostVnd != null ? ' | ' + esc(formatVnd(st.estimatedCostVnd)) : '') +
                      '</div>' +
                    '</div>' +
                  '</label>';
                }).join('') + '</div>') +
            '</div>';
          }).join('') + '</div>' +
        '</div>';
      }).join('') + '</div>';

      var selTripObj = null;
      for (var i = 0; i < userTrips.length; i++) {
        if (userTrips[i].id === state.targetTripId) { selTripObj = userTrips[i]; break; }
      }
      var targetDays = (selTripObj && selTripObj.days) || [];
      var targetTripOpts = userTrips.map(function (ut) {
        return '<option value="' + esc(ut.id) + '"' + (ut.id === state.targetTripId ? ' selected' : '') + '>' + esc(ut.name) + '</option>';
      }).join('');
      var targetDayOpts = targetDays.map(function (d) {
        return '<option value="' + esc(d.id) + '">' + esc(d.label) + '</option>';
      }).join('');

      var cpFormHtml = '<form id="tt-cp-form" class="tt-card" style="padding:12px;">' +
        '<div class="tt-between" style="margin-bottom:8px;">' +
          '<strong>Cherry-pick điểm dừng đã chọn</strong>' +
          '<span class="tt-badge tt-badge-primary tt-tabular">Đã chọn: ' + selectedCount() + ' / ' + MAX_CHERRY_PICK + '</span>' +
        '</div>' +
        '<div class="tt-grid-2">' +
          '<div class="tt-field"><label class="tt-label">Hành động</label>' +
            '<select id="tt-cp-mode" class="tt-select">' +
              '<option value="create_trip"' + (state.mode === 'create_trip' ? ' selected' : '') + '>Tạo chuyến đi mới</option>' +
              (userTrips.length > 0 ? '<option value="append_to_trip"' + (state.mode === 'append_to_trip' ? ' selected' : '') + '>Thêm vào chuyến đi hiện có</option>' : '') +
            '</select></div>' +
          (state.mode === 'create_trip'
            ? '<div class="tt-field"><label class="tt-label">Tên chuyến đi mới</label>' +
                '<input type="text" id="tt-cp-trip-name" class="tt-input" minlength="2" maxlength="120" required placeholder="Chuyến đi mới từ so sánh"></div>' +
              '<div class="tt-field"><label class="tt-label">Ngày khởi hành (tùy chọn)</label>' +
                '<input type="date" id="tt-cp-start-date" class="tt-input"></div>'
            : '<div class="tt-field"><label class="tt-label">Chuyến đi đích</label>' +
                '<select id="tt-cp-target-trip" class="tt-select">' + targetTripOpts + '</select></div>' +
              '<div class="tt-field"><label class="tt-label">Ngày đích</label>' +
                '<select id="tt-cp-target-day" class="tt-select">' + targetDayOpts + '</select></div>') +
        '</div>' +
        '<button type="submit" class="tt-btn tt-btn-primary tt-btn-sm" style="margin-top:8px;"' + (selectedCount() === 0 ? ' disabled' : '') + '>Tạo / Thêm điểm dừng</button>' +
      '</form>';

      root.innerHTML = kpiHtml + cardsHtml + daysHtml + cpFormHtml;
      bindEvents();
    }

    function findStopData(tripId, stopId, dayNum) {
      var dayRows = (state.data && state.data.comparison && state.data.comparison.dayRows) || [];
      for (var i = 0; i < dayRows.length; i++) {
        var cols = dayRows[i].columns || [];
        for (var j = 0; j < cols.length; j++) {
          var stops = cols[j].stops || [];
          for (var k = 0; k < stops.length; k++) {
            var st = stops[k];
            if (st.tripId === tripId && st.stopId === stopId) {
              return {
                sourceTripId: st.tripId,
                stopId: st.stopId,
                placeId: st.seedPlaceId || null,
                name: st.name,
                startTime: st.startTime || '09:00',
                durationMin: st.durationMin || 90,
                note: st.notes || null,
                cost: st.estimatedCostVnd != null ? st.estimatedCostVnd : null,
                lat: st.lat != null ? st.lat : null,
                lng: st.lng != null ? st.lng : null,
                suggestedDayNumber: dayNum || st.dayNumber || 1
              };
            }
          }
        }
      }
      return null;
    }

    function bindEvents() {
      root.querySelectorAll('[data-cp-key]').forEach(function (cb) {
        cb.addEventListener('change', function () {
          var key = cb.getAttribute('data-cp-key');
          if (cb.checked) {
            if (selectedCount() >= MAX_CHERRY_PICK) {
              cb.checked = false;
              toast('Tối đa ' + MAX_CHERRY_PICK + ' điểm dừng mỗi lần cherry-pick.', true);
              return;
            }
            var parts = key.split(':');
            var dayNum = parseInt(cb.getAttribute('data-cp-day') || '1', 10);
            var stData = findStopData(parts[0], parts[1], dayNum);
            if (stData) state.selectedStops[key] = stData;
          } else {
            delete state.selectedStops[key];
          }
          render();
        });
      });

      root.querySelectorAll('[data-fork-trip]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var sid = btn.getAttribute('data-fork-trip');
          var title = btn.getAttribute('data-fork-title') || '';
          apiCall('/api/trips/compare/fork', {
            method: 'POST',
            body: { sourceTripId: sid, name: title ? (title + ' (Bản sao)') : undefined }
          }).then(function (res) {
            toast('Đã nhân bản lịch trình!');
            if (res && res.tripId) {
              window.location.href = '/trips/' + encodeURIComponent(res.tripId);
            }
          }).catch(function (err) {
            if (err && err.status === 401) { redirectLogin(); return; }
            toast(err.message, true);
          });
        });
      });

      var modeEl = document.getElementById('tt-cp-mode');
      if (modeEl) {
        modeEl.addEventListener('change', function () {
          state.mode = modeEl.value;
          render();
        });
      }

      var targetTripEl = document.getElementById('tt-cp-target-trip');
      if (targetTripEl) {
        targetTripEl.addEventListener('change', function () {
          state.targetTripId = targetTripEl.value;
          render();
        });
      }

      var cpForm = document.getElementById('tt-cp-form');
      if (cpForm) {
        cpForm.addEventListener('submit', function (ev) {
          ev.preventDefault();
          var stops = Object.keys(state.selectedStops).map(function (k) { return state.selectedStops[k]; });
          if (stops.length === 0) return;

          var body = { mode: state.mode, stops: stops };
          if (state.mode === 'create_trip') {
            body.tripName = (document.getElementById('tt-cp-trip-name').value || '').trim();
            var sd = (document.getElementById('tt-cp-start-date').value || '').trim();
            if (sd) body.startDate = sd;
          } else {
            body.targetTripId = document.getElementById('tt-cp-target-trip').value;
            body.targetDayId = document.getElementById('tt-cp-target-day').value;
          }

          apiCall('/api/trips/compare/cherry-pick', {
            method: 'POST',
            body: body
          }).then(function (res) {
            toast('Đã lưu ' + (res.addedCount || stops.length) + ' điểm dừng!');
            if (res && res.tripId) {
              window.location.href = '/trips/' + encodeURIComponent(res.tripId);
            }
          }).catch(function (err) {
            if (err && err.status === 401) { redirectLogin(); return; }
            toast(err.message, true);
          });
        });
      }
    }

    load();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
