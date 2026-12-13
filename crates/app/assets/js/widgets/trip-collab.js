(function () {
  'use strict';

  var KIND_LABELS = {
    add: 'Thêm điểm dừng',
    replace: 'Thay thế điểm dừng',
    remove: 'Xóa điểm dừng',
    reschedule: 'Dời lịch điểm dừng'
  };

  var STATUS_LABELS = {
    pending: 'Chờ duyệt',
    approved: 'Đã chấp nhận',
    rejected: 'Đã từ chối',
    withdrawn: 'Đã rút lại'
  };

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

  function formatDate(iso) {
    if (!iso) return '';
    try {
      return new Date(iso).toLocaleString('vi-VN');
    } catch (_) {
      return iso;
    }
  }

  function init() {
    var root = document.getElementById('tt-collab-card');
    if (!root) return;

    var tripId = root.getAttribute('data-trip-id') || '';
    if (!tripId) return;
    var canManage = root.getAttribute('data-can-manage') === 'true' || root.getAttribute('data-can-manage') === '1';
    var currentUserId = root.getAttribute('data-current-user-id') || '';

    var state = {
      tab: 'proposals',
      proposals: [],
      versions: [],
      days: [],
      stops: [],
      suggestions: [],
      presence: [],
      loading: true,
      error: null,
      formKind: 'add',
      selectedPlaceId: '',
      selectedCustomName: ''
    };

    function loadAll() {
      state.loading = true;
      render();
      var base = '/api/trips/' + encodeURIComponent(tripId);
      Promise.all([
        apiCall(base + '/proposals'),
        apiCall(base + '/versions'),
        apiCall(base).catch(function () { return null; })
      ]).then(function (results) {
        state.proposals = (results[0] && results[0].proposals) || [];
        state.versions = (results[1] && results[1].versions) || [];
        var tripRes = results[2];
        var days = (tripRes && tripRes.trip && tripRes.trip.days) || (tripRes && tripRes.days) || [];
        state.days = days.map(function (d, idx) {
          return { id: d.id, label: d.label || ('Ngày ' + (idx + 1)) };
        });
        var stops = [];
        days.forEach(function (d, di) {
          (d.stops || []).forEach(function (s) {
            var lbl = s.customName || (s.place && s.place.name) || 'Điểm dừng';
            stops.push({ id: s.id, label: 'Ngày ' + (di + 1) + ' - ' + lbl + (s.startTime ? ' (' + s.startTime + ')' : '') });
          });
        });
        state.stops = stops;
        state.loading = false;
        state.error = null;
        render();
      }).catch(function (err) {
        state.loading = false;
        state.error = err && err.message ? err.message : 'Không thể tải dữ liệu cộng tác.';
        render();
      });
    }

    function renderProposalPayload(p) {
      var pl = p.payload || {};
      var parts = [];
      if (pl.customName) parts.push('Địa điểm: ' + pl.customName);
      if (pl.startTime) parts.push('Giờ: ' + pl.startTime);
      if (pl.durationMin) parts.push('Thời lượng: ' + pl.durationMin + ' phút');
      return parts.join(' | ');
    }

    function renderProposalsTab() {
      var listHtml = state.proposals.length === 0
        ? '<div class="tt-muted">Chưa có đề xuất thay đổi nào.</div>'
        : '<div class="tt-stack" style="gap:8px;margin-bottom:14px;">' + state.proposals.map(function (p) {
          var votes = p.votes || {};
          var isPending = p.status === 'pending';
          var canWithdraw = isPending && (p.authorId === currentUserId || canManage);
          var payloadSummary = renderProposalPayload(p);

          return '<div class="tt-card" style="padding:10px;">' +
            '<div class="tt-between" style="gap:8px;flex-wrap:wrap;margin-bottom:6px;">' +
              '<div class="tt-row" style="gap:6px;">' +
                '<span class="tt-badge tt-badge-primary">' + esc(KIND_LABELS[p.kind] || p.kind) + '</span>' +
                '<span class="tt-badge">' + esc(STATUS_LABELS[p.status] || p.status) + '</span>' +
                '<span class="tt-muted" style="font-size:0.82rem;">bởi ' + esc(p.authorDisplayName || 'Thành viên') + '</span>' +
              '</div>' +
              '<span class="tt-muted" style="font-size:0.78rem;">' + esc(formatDate(p.createdAt)) + '</span>' +
            '</div>' +
            '<div style="margin-bottom:6px;">' + esc(p.reason) + '</div>' +
            (payloadSummary ? '<div class="tt-muted" style="font-size:0.82rem;margin-bottom:6px;">' + esc(payloadSummary) + '</div>' : '') +
            '<div class="tt-between" style="gap:8px;flex-wrap:wrap;">' +
              '<div class="tt-row" style="gap:6px;">' +
                '<button type="button" class="tt-btn tt-btn-sm ' + (votes.myVote === 'up' ? 'tt-btn-primary' : 'tt-btn-outline') + '" data-prop-vote="' + esc(p.id) + '" data-vote-val="up"' + (isPending ? '' : ' disabled') + '>Đồng ý (' + esc(votes.upCount || 0) + ')</button>' +
                '<button type="button" class="tt-btn tt-btn-sm ' + (votes.myVote === 'down' ? 'tt-btn-danger' : 'tt-btn-outline') + '" data-prop-vote="' + esc(p.id) + '" data-vote-val="down"' + (isPending ? '' : ' disabled') + '>Không đồng ý (' + esc(votes.downCount || 0) + ')</button>' +
              '</div>' +
              '<div class="tt-row" style="gap:6px;">' +
                (canWithdraw ? '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-prop-decide="' + esc(p.id) + '" data-decide-val="withdraw">Rút lại</button>' : '') +
                (isPending && canManage ? '<button type="button" class="tt-btn tt-btn-primary tt-btn-sm" data-prop-decide="' + esc(p.id) + '" data-decide-val="approve">Chấp nhận</button>' : '') +
                (isPending && canManage ? '<button type="button" class="tt-btn tt-btn-danger tt-btn-sm" data-prop-decide="' + esc(p.id) + '" data-decide-val="reject">Từ chối</button>' : '') +
              '</div>' +
            '</div>' +
          '</div>';
        }).join('') + '</div>';

      var dayOpts = '<option value="">-- Chọn ngày --</option>' + state.days.map(function (d) {
        return '<option value="' + esc(d.id) + '">' + esc(d.label) + '</option>';
      }).join('');
      var stopOpts = '<option value="">-- Chọn điểm dừng --</option>' + state.stops.map(function (s) {
        return '<option value="' + esc(s.id) + '">' + esc(s.label) + '</option>';
      }).join('');

      var k = state.formKind;
      var showDay = k === 'add' || k === 'reschedule';
      var showStop = k === 'replace' || k === 'remove' || k === 'reschedule';
      var showPlace = k === 'add' || k === 'replace';
      var showTime = k === 'add' || k === 'reschedule';

      var sugHtml = state.suggestions.length === 0 ? '' :
        '<div style="margin-top:8px;">' +
          '<div class="tt-label" style="margin-bottom:4px;">Địa điểm gợi ý</div>' +
          '<div class="tt-row" style="gap:6px;flex-wrap:wrap;">' + state.suggestions.map(function (sg) {
            var pl = sg.place || {};
            var rsn = (sg.reasonsVi || []).join(', ');
            return '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-pick-suggestion="' + esc(pl.id) + '" data-pick-name="' + esc(pl.name) + '" title="' + esc(rsn) + '">' +
              esc(pl.name) +
            '</button>';
          }).join('') + '</div>' +
        '</div>';

      var formHtml = '<form id="tt-prop-form" class="tt-card" style="padding:12px;">' +
        '<strong style="display:block;margin-bottom:8px;">Tạo đề xuất đổi lịch</strong>' +
        '<div class="tt-grid-2">' +
          '<div class="tt-field"><label class="tt-label">Loại đề xuất</label>' +
            '<select id="tt-prop-kind" class="tt-select">' +
              '<option value="add"' + (k === 'add' ? ' selected' : '') + '>Thêm điểm dừng</option>' +
              '<option value="replace"' + (k === 'replace' ? ' selected' : '') + '>Thay thế điểm dừng</option>' +
              '<option value="remove"' + (k === 'remove' ? ' selected' : '') + '>Xóa điểm dừng</option>' +
              '<option value="reschedule"' + (k === 'reschedule' ? ' selected' : '') + '>Dời lịch điểm dừng</option>' +
            '</select></div>' +
          (showDay ? '<div class="tt-field"><label class="tt-label">Ngày' + (k === 'reschedule' ? ' (tùy chọn)' : '') + '</label>' +
            '<select id="tt-prop-day" class="tt-select">' + dayOpts + '</select></div>' : '') +
          (showStop ? '<div class="tt-field"><label class="tt-label">Điểm dừng mục tiêu</label>' +
            '<select id="tt-prop-stop" class="tt-select">' + stopOpts + '</select></div>' : '') +
          (showPlace ? '<div class="tt-field"><label class="tt-label">Tên địa điểm mới</label>' +
            '<input type="text" id="tt-prop-name" class="tt-input" value="' + esc(state.selectedCustomName) + '" placeholder="Nhập tên hoặc chọn từ gợi ý">' +
            '<input type="hidden" id="tt-prop-place-id" value="' + esc(state.selectedPlaceId) + '"></div>' : '') +
          (showTime ? '<div class="tt-field"><label class="tt-label">Giờ bắt đầu (HH:mm)</label>' +
            '<input type="text" id="tt-prop-time" class="tt-input" placeholder="09:00" pattern="^([01]\\d|2[0-3]):[0-5]\\d$"></div>' : '') +
          (showTime ? '<div class="tt-field"><label class="tt-label">Thời lượng (phút)</label>' +
            '<input type="number" id="tt-prop-dur" class="tt-input" min="5" max="1440" placeholder="90"></div>' : '') +
        '</div>' +
        '<div class="tt-field" style="margin-top:6px;"><label class="tt-label">Lý do đề xuất (tối thiểu 3 ký tự)</label>' +
          '<input type="text" id="tt-prop-reason" class="tt-input" minlength="3" maxlength="600" required placeholder="Giải thích ngắn gọn lý do..."></div>' +
        '<div class="tt-row" style="gap:8px;margin-top:8px;">' +
          '<button type="submit" class="tt-btn tt-btn-primary tt-btn-sm">Gửi đề xuất</button>' +
          (showPlace ? '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-prop-load-sug">Gợi ý địa điểm</button>' : '') +
        '</div>' +
        sugHtml +
      '</form>';

      return listHtml + formHtml;
    }

    function renderVersionsTab() {
      if (state.versions.length === 0) {
        return '<div class="tt-muted">Chưa có bản lưu phiên bản nào.</div>';
      }
      return '<div class="tt-stack" style="gap:8px;">' + state.versions.map(function (v) {
        return '<div class="tt-between tt-card" style="padding:10px;gap:8px;flex-wrap:wrap;">' +
          '<div>' +
            '<div class="tt-row" style="gap:6px;">' +
              '<strong>v' + esc(v.versionNumber) + ' - ' + esc(v.label) + '</strong>' +
              '<span class="tt-badge tt-tabular">' + esc(v.dayCount) + ' ngày, ' + esc(v.stopCount) + ' điểm</span>' +
            '</div>' +
            '<div class="tt-muted" style="font-size:0.8rem;margin-top:4px;">' +
              'Tạo bởi: ' + esc(v.createdByDisplayName || 'Hệ thống') + ' | ' + esc(formatDate(v.createdAt)) +
            '</div>' +
          '</div>' +
          (canManage ? '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-ver-restore="' + esc(v.id) + '" data-ver-num="' + esc(v.versionNumber) + '">Khôi phục</button>' : '') +
        '</div>';
      }).join('') + '</div>';
    }

    function render() {
      if (state.loading) {
        root.innerHTML = '<div class="tt-muted">Đang tải đề xuất và lịch sử phiên bản...</div>';
        return;
      }
      if (state.error) {
        root.innerHTML = '<div class="tt-muted" style="color:var(--danger,#dc2626);">' + esc(state.error) + '</div>';
        return;
      }

      var presenceHtml = renderPresenceStrip();
      var headerHtml = '<div class="tt-between" style="margin-bottom:12px;flex-wrap:wrap;gap:8px;">' +
        '<div>' +
          '<strong style="font-size:1.05rem;">Cộng tác &amp; Lịch sử phiên bản</strong>' +
          '<div id="tt-collab-presence" style="margin-top:4px;">' + presenceHtml + '</div>' +
        '</div>' +
        '<div class="tt-seg-tabs" role="tablist">' +
          '<button type="button" class="tt-seg-tab ' + (state.tab === 'proposals' ? 'active' : '') + '" data-collab-tab="proposals">Đề xuất (' + state.proposals.length + ')</button>' +
          '<button type="button" class="tt-seg-tab ' + (state.tab === 'versions' ? 'active' : '') + '" data-collab-tab="versions">Phiên bản (' + state.versions.length + ')</button>' +
        '</div>' +
      '</div>';

      var bodyHtml = state.tab === 'proposals' ? renderProposalsTab() : renderVersionsTab();
      root.innerHTML = headerHtml + bodyHtml;
      bindEvents();
    }

    function bindEvents() {
      root.querySelectorAll('[data-collab-tab]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          state.tab = btn.getAttribute('data-collab-tab');
          render();
        });
      });

      root.querySelectorAll('[data-prop-vote]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var pid = btn.getAttribute('data-prop-vote');
          var val = btn.getAttribute('data-vote-val');
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/proposals/' + encodeURIComponent(pid) + '/vote', {
            method: 'POST',
            body: { vote: val }
          }).then(function (res) {
            if (res && res.proposal) {
              state.proposals = state.proposals.map(function (p) {
                return p.id === pid ? res.proposal : p;
              });
            }
            render();
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      });

      root.querySelectorAll('[data-prop-decide]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var pid = btn.getAttribute('data-prop-decide');
          var dec = btn.getAttribute('data-decide-val');
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/proposals/' + encodeURIComponent(pid) + '/decision', {
            method: 'POST',
            body: { decision: dec }
          }).then(function (res) {
            if (res && res.proposal) {
              state.proposals = state.proposals.map(function (p) {
                return p.id === pid ? res.proposal : p;
              });
            }
            if (dec === 'approve') {
              toast('Đã chấp nhận đề xuất và lưu bản sao lưu phiên bản tự động!');
              setTimeout(function () { window.location.reload(); }, 600);
              return;
            }
            toast(dec === 'reject' ? 'Đã từ chối đề xuất.' : 'Đã rút lại đề xuất.');
            render();
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      });

      var kindSel = document.getElementById('tt-prop-kind');
      if (kindSel) {
        kindSel.addEventListener('change', function () {
          state.formKind = kindSel.value;
          render();
        });
      }

      var sugBtn = document.getElementById('tt-prop-load-sug');
      if (sugBtn) {
        sugBtn.addEventListener('click', function () {
          var stopEl = document.getElementById('tt-prop-stop');
          var sid = stopEl ? stopEl.value : '';
          var url = '/api/trips/' + encodeURIComponent(tripId) + '/proposals/suggestions?limit=6' +
            (sid ? '&stopId=' + encodeURIComponent(sid) : '');
          apiCall(url).then(function (res) {
            state.suggestions = (res && res.suggestions) || [];
            if (state.suggestions.length === 0) toast('Không tìm thấy gợi ý phù hợp.');
            render();
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      }

      root.querySelectorAll('[data-pick-suggestion]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          state.selectedPlaceId = btn.getAttribute('data-pick-suggestion') || '';
          state.selectedCustomName = btn.getAttribute('data-pick-name') || '';
          var pidEl = document.getElementById('tt-prop-place-id');
          var nameEl = document.getElementById('tt-prop-name');
          if (pidEl) pidEl.value = state.selectedPlaceId;
          if (nameEl) nameEl.value = state.selectedCustomName;
        });
      });

      var propForm = document.getElementById('tt-prop-form');
      if (propForm) {
        propForm.addEventListener('submit', function (ev) {
          ev.preventDefault();
          var kind = state.formKind;
          var reason = (document.getElementById('tt-prop-reason').value || '').trim();
          var payload = {};
          var dayEl = document.getElementById('tt-prop-day');
          var stopEl = document.getElementById('tt-prop-stop');
          var nameEl = document.getElementById('tt-prop-name');
          var pidEl = document.getElementById('tt-prop-place-id');
          var timeEl = document.getElementById('tt-prop-time');
          var durEl = document.getElementById('tt-prop-dur');

          if (dayEl && dayEl.value) payload.dayId = dayEl.value;
          if (stopEl && stopEl.value) payload.targetStopId = stopEl.value;
          if (pidEl && pidEl.value) payload.placeId = pidEl.value;
          if (nameEl && nameEl.value.trim()) payload.customName = nameEl.value.trim();
          if (timeEl && timeEl.value.trim()) payload.startTime = timeEl.value.trim();
          if (durEl && durEl.value) payload.durationMin = parseInt(durEl.value, 10);

          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/proposals', {
            method: 'POST',
            body: { kind: kind, reason: reason, payload: payload }
          }).then(function (res) {
            if (res && res.proposal) state.proposals.unshift(res.proposal);
            state.selectedPlaceId = '';
            state.selectedCustomName = '';
            toast('Đã gửi đề xuất!');
            render();
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      }

      root.querySelectorAll('[data-ver-restore]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var vid = btn.getAttribute('data-ver-restore');
          var vnum = btn.getAttribute('data-ver-num');
          if (!vid || !window.confirm('Khôi phục lịch trình về phiên bản v' + vnum + '? Hệ thống sẽ tự động lưu bản sao lưu hiện tại trước khi khôi phục.')) return;
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/versions/' + encodeURIComponent(vid) + '/restore', {
            method: 'POST',
            body: {}
          }).then(function () {
            toast('Đã khôi phục phiên bản v' + vnum + '!');
            setTimeout(function () { window.location.reload(); }, 600);
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      });
    }

    function renderPresenceStrip() {
      var list = Array.isArray(state.presence) ? state.presence : [];
      if (list.length === 0) return '';
      return '<span class="tt-muted" style="font-size:0.8rem;">Đang xem: ' +
        list.map(function (m) {
          return '<span class="tt-badge" style="margin-right:4px;">' + esc(m.displayName || m.username || 'Thành viên') + '</span>';
        }).join('') +
      '</span>';
    }

    function updatePresenceDom() {
      var el = document.getElementById('tt-collab-presence');
      if (el) el.innerHTML = renderPresenceStrip();
    }

    function connectRealtime() {
      var sseUrl = '/api/trips/' + encodeURIComponent(tripId) + '/events';
      var connectFn = (window.TT && window.TT.sse && typeof window.TT.sse.connect === 'function')
        ? window.TT.sse.connect
        : function (u, h) {
            if (typeof EventSource === 'undefined') return null;
            var es = new EventSource(u, { withCredentials: true });
            Object.keys(h || {}).forEach(function (k) { es.addEventListener(k, h[k]); });
            return es;
          };

      var reloadTimer = null;
      function scheduleReload() {
        clearTimeout(reloadTimer);
        reloadTimer = setTimeout(loadAll, 350);
      }

      var es = connectFn(sseUrl, {
        presence: function (ev) {
          try {
            var data = JSON.parse(ev.data || '{}');
            state.presence = Array.isArray(data.members) ? data.members : [];
            updatePresenceDom();
          } catch (_) {}
        },
        activity: function () {
          scheduleReload();
        },
        resync: function () {
          scheduleReload();
        },
        kicked: function (ev) {
          try {
            var data = JSON.parse(ev.data || '{}');
            toast(data.reason || 'Bạn không còn quyền truy cập chuyến đi này.', true);
          } catch (_) {}
          setTimeout(function () { window.location.href = '/trips'; }, 800);
        }
      });

      var hbTimer = setInterval(function () {
        if (document.visibilityState === 'hidden') return;
        apiCall('/api/trips/' + encodeURIComponent(tripId) + '/presence/heartbeat', {
          method: 'POST',
          body: {}
        }).then(function (res) {
          if (res && Array.isArray(res.members)) {
            state.presence = res.members;
            updatePresenceDom();
          }
        }).catch(function () {});
      }, 45000);

      window.addEventListener('pagehide', function () {
        clearInterval(hbTimer);
        if (es && typeof es.close === 'function') es.close();
        try {
          fetch('/api/trips/' + encodeURIComponent(tripId) + '/presence/leave', {
            method: 'POST',
            credentials: 'same-origin',
            keepalive: true,
            headers: { 'Content-Type': 'application/json' },
            body: '{}'
          });
        } catch (_) {}
      });
    }

    loadAll();
    connectRealtime();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
