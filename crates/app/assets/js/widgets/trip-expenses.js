(function () {
  'use strict';

  var CATEGORIES = [
    { slug: 'an-uong', label: 'Ăn uống' },
    { slug: 'di-chuyen', label: 'Di chuyển' },
    { slug: 'luu-tru', label: 'Lưu trú' },
    { slug: 've-tham-quan', label: 'Vé tham quan' },
    { slug: 'mua-sam', label: 'Mua sắm' },
    { slug: 'khac', label: 'Khác' }
  ];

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
    var num = Number(n || 0);
    var sign = num < 0 ? '-' : '';
    var abs = Math.abs(Math.round(num));
    return sign + abs.toString().replace(/\B(?=(\d{3})+(?!\d))/g, '.') + ' đ';
  }

  function categoryLabel(slug) {
    for (var i = 0; i < CATEGORIES.length; i++) {
      if (CATEGORIES[i].slug === slug) return CATEGORIES[i].label;
    }
    return slug || 'Khác';
  }

  function init() {
    var root = document.getElementById('tt-expenses-card');
    if (!root) return;

    var tripId = root.getAttribute('data-trip-id') || '';
    if (!tripId) return;
    var canEdit = root.getAttribute('data-can-edit') === 'true' || root.getAttribute('data-can-edit') === '1';
    var currentUserId = root.getAttribute('data-current-user-id') || '';

    var state = {
      overview: null,
      stops: [],
      editingId: null,
      loading: true,
      error: null
    };

    function load() {
      state.loading = true;
      render();
      var tripUrl = '/api/trips/' + encodeURIComponent(tripId);
      var expUrl = tripUrl + '/expenses';
      Promise.all([
        apiCall(expUrl),
        apiCall(tripUrl).catch(function () { return null; })
      ]).then(function (results) {
        state.overview = results[0];
        var tripRes = results[1];
        var stops = [];
        var days = (tripRes && tripRes.trip && tripRes.trip.days) || (tripRes && tripRes.days) || [];
        days.forEach(function (d, di) {
          (d.stops || []).forEach(function (s) {
            var lbl = s.customName || (s.place && s.place.name) || 'Điểm dừng';
            stops.push({ id: s.id, label: 'Ngày ' + (di + 1) + ' - ' + lbl });
          });
        });
        state.stops = stops;
        state.loading = false;
        state.error = null;
        render();
      }).catch(function (err) {
        state.loading = false;
        state.error = err && err.message ? err.message : 'Không thể tải dữ liệu chi phí.';
        render();
      });
    }

    function renderForm(editingExpense) {
      var participants = (state.overview && state.overview.participants) || [];
      var isEdit = Boolean(editingExpense);
      var titleVal = isEdit ? editingExpense.title : '';
      var catVal = isEdit ? editingExpense.category : 'an-uong';
      var amtVal = isEdit ? editingExpense.amountVnd : '';
      var paidByVal = isEdit ? editingExpense.paidByUserId : (currentUserId || (participants[0] && participants[0].userId) || '');
      var stopVal = isEdit ? (editingExpense.stopId || '') : '';
      var noteVal = isEdit ? (editingExpense.note || '') : '';
      var splitMode = isEdit ? (editingExpense.splitMode || 'equal') : 'equal';

      var selectedMap = {};
      var customMap = {};
      if (isEdit && Array.isArray(editingExpense.splits)) {
        editingExpense.splits.forEach(function (sp) {
          selectedMap[sp.userId] = true;
          customMap[sp.userId] = sp.amountVnd;
        });
      } else {
        participants.forEach(function (p) { selectedMap[p.userId] = true; });
      }

      var catOptions = CATEGORIES.map(function (c) {
        return '<option value="' + esc(c.slug) + '"' + (c.slug === catVal ? ' selected' : '') + '>' + esc(c.label) + '</option>';
      }).join('');

      var payerOptions = participants.map(function (p) {
        return '<option value="' + esc(p.userId) + '"' + (p.userId === paidByVal ? ' selected' : '') + '>' + esc(p.displayName) + '</option>';
      }).join('');

      var stopOptions = '<option value="">-- Không gắn điểm dừng --</option>' + state.stops.map(function (s) {
        return '<option value="' + esc(s.id) + '"' + (s.id === stopVal ? ' selected' : '') + '>' + esc(s.label) + '</option>';
      }).join('');

      var equalBoxes = participants.map(function (p) {
        return '<label class="tt-row" style="gap:6px;cursor:pointer;">' +
          '<input type="checkbox" data-exp-eq-uid="' + esc(p.userId) + '"' + (selectedMap[p.userId] ? ' checked' : '') + '>' +
          '<span>' + esc(p.displayName) + '</span>' +
        '</label>';
      }).join('');

      var customRows = participants.map(function (p) {
        var val = customMap[p.userId] != null ? customMap[p.userId] : 0;
        return '<div class="tt-between" style="gap:8px;margin-bottom:6px;">' +
          '<span>' + esc(p.displayName) + '</span>' +
          '<input type="number" min="0" step="1" class="tt-input" style="max-width:160px;" data-exp-custom-uid="' + esc(p.userId) + '" value="' + esc(val) + '">' +
        '</div>';
      }).join('');

      return '<form id="tt-exp-form" class="tt-card" style="margin-top:12px;padding:12px;">' +
        '<div class="tt-between" style="margin-bottom:10px;">' +
          '<strong>' + (isEdit ? 'Chỉnh sửa khoản chi' : 'Thêm khoản chi mới') + '</strong>' +
          (isEdit ? '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-exp-cancel-edit">Hủy</button>' : '') +
        '</div>' +
        '<div class="tt-grid-2">' +
          '<div class="tt-field"><label class="tt-label">Tên khoản chi</label>' +
            '<input type="text" id="tt-exp-title" class="tt-input" maxlength="160" required value="' + esc(titleVal) + '" placeholder="Ví dụ: Bữa tối hải sản"></div>' +
          '<div class="tt-field"><label class="tt-label">Danh mục</label>' +
            '<select id="tt-exp-category" class="tt-select">' + catOptions + '</select></div>' +
          '<div class="tt-field"><label class="tt-label">Số tiền (VND)</label>' +
            '<input type="number" id="tt-exp-amount" class="tt-input" min="1" max="2000000000" step="1" required value="' + esc(amtVal) + '" placeholder="500000"></div>' +
          '<div class="tt-field"><label class="tt-label">Người trả</label>' +
            '<select id="tt-exp-payer" class="tt-select">' + payerOptions + '</select></div>' +
          '<div class="tt-field"><label class="tt-label">Điểm dừng (tùy chọn)</label>' +
            '<select id="tt-exp-stop" class="tt-select">' + stopOptions + '</select></div>' +
          '<div class="tt-field"><label class="tt-label">Chế độ chia</label>' +
            '<select id="tt-exp-mode" class="tt-select">' +
              '<option value="equal"' + (splitMode === 'equal' ? ' selected' : '') + '>Chia đều</option>' +
              '<option value="custom"' + (splitMode === 'custom' ? ' selected' : '') + '>Tùy chỉnh VND</option>' +
            '</select></div>' +
        '</div>' +
        '<div id="tt-exp-equal-wrap" style="margin-top:8px;' + (splitMode === 'equal' ? '' : 'display:none;') + '">' +
          '<div class="tt-label" style="margin-bottom:6px;">Thành viên chia đều</div>' +
          '<div class="tt-row" style="gap:12px;flex-wrap:wrap;">' + equalBoxes + '</div>' +
        '</div>' +
        '<div id="tt-exp-custom-wrap" style="margin-top:8px;' + (splitMode === 'custom' ? '' : 'display:none;') + '">' +
          '<div class="tt-between" style="margin-bottom:6px;">' +
            '<span class="tt-label">Chia tùy chỉnh (VND)</span>' +
            '<span id="tt-exp-custom-delta" class="tt-badge">Chênh lệch: 0 đ</span>' +
          '</div>' +
          customRows +
        '</div>' +
        '<div class="tt-field" style="margin-top:8px;"><label class="tt-label">Ghi chú</label>' +
          '<input type="text" id="tt-exp-note" class="tt-input" maxlength="500" value="' + esc(noteVal) + '" placeholder="Ghi chú thêm (nếu có)"></div>' +
        '<div style="margin-top:10px;">' +
          '<button type="submit" id="tt-exp-submit" class="tt-btn tt-btn-primary tt-btn-sm">' + (isEdit ? 'Lưu thay đổi' : 'Ghi nhận khoản chi') + '</button>' +
        '</div>' +
      '</form>';
    }

    function render() {
      if (state.loading) {
        root.innerHTML = '<div class="tt-muted">Đang tải chi phí và quyết toán...</div>';
        return;
      }
      if (state.error) {
        root.innerHTML = '<div class="tt-muted" style="color:var(--danger,#dc2626);">' + esc(state.error) + '</div>';
        return;
      }

      var ov = state.overview || {};
      var settlement = ov.settlement || {};
      var expenses = ov.expenses || [];
      var balances = settlement.balances || [];
      var transfers = settlement.transfers || [];

      var kpiHtml = '<div class="tt-between" style="margin-bottom:12px;">' +
        '<div><strong style="font-size:1.05rem;">Chi phí &amp; Quyết toán nhóm</strong>' +
          '<div class="tt-muted tt-tabular" style="font-size:0.85rem;">' + esc(settlement.expenseCount || 0) + ' khoản chi</div></div>' +
        '<div class="tt-badge tt-badge-primary tt-tabular" style="font-size:0.95rem;">Tổng chi: ' + esc(formatVnd(settlement.totalSpentVnd || 0)) + '</div>' +
      '</div>';

      var balancesHtml = '<div style="margin-bottom:12px;">' +
        '<div class="tt-label" style="margin-bottom:6px;">Số dư thành viên</div>' +
        (balances.length === 0 ? '<div class="tt-muted">Chưa có dữ liệu số dư.</div>' :
          '<div class="tt-stack" style="gap:6px;">' + balances.map(function (b) {
            var net = Number(b.netVnd || 0);
            var cls = net > 0 ? 'color:var(--success,#16a34a);' : (net < 0 ? 'color:var(--danger,#dc2626);' : '');
            return '<div class="tt-between tt-tabular" style="font-size:0.9rem;padding:6px 8px;border:1px solid var(--border);border-radius:8px;">' +
              '<span><strong>' + esc(b.displayName) + '</strong> (Đã trả: ' + esc(formatVnd(b.paidVnd)) + ', Phần chia: ' + esc(formatVnd(b.owedVnd)) + ')</span>' +
              '<strong style="' + cls + '">' + (net > 0 ? '+' : '') + esc(formatVnd(net)) + '</strong>' +
            '</div>';
          }).join('') + '</div>') +
      '</div>';

      var transfersHtml = '<div style="margin-bottom:12px;">' +
        '<div class="tt-label" style="margin-bottom:6px;">Đề xuất chuyển khoản quyết toán</div>' +
        (transfers.length === 0 ? '<div class="tt-muted">Mọi người đã cân bằng chi phí.</div>' :
          '<div class="tt-stack" style="gap:6px;">' + transfers.map(function (t) {
            var line = t.summaryVi || (t.fromDisplayName + ' chuyển ' + t.toDisplayName + ' ' + formatVnd(t.amountVnd));
            return '<div class="tt-badge tt-tabular" style="justify-content:flex-start;padding:8px 10px;">' + esc(line) + '</div>';
          }).join('') + '</div>') +
      '</div>';

      var editingExpense = null;
      if (state.editingId) {
        for (var i = 0; i < expenses.length; i++) {
          if (expenses[i].id === state.editingId) { editingExpense = expenses[i]; break; }
        }
      }

      var ledgerHtml = '<div>' +
        '<div class="tt-label" style="margin-bottom:6px;">Sổ chi phí</div>' +
        (expenses.length === 0 ? '<div class="tt-muted">Chưa có khoản chi nào được ghi nhận.</div>' :
          '<div class="tt-stack" style="gap:8px;">' + expenses.map(function (e) {
            var splitSummary = (e.splits || []).map(function (sp) {
              return sp.displayName + ': ' + formatVnd(sp.amountVnd);
            }).join(', ');
            var actions = canEdit ? (
              '<div class="tt-row" style="gap:6px;flex-shrink:0;">' +
                '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-exp-edit="' + esc(e.id) + '">Sửa</button>' +
                '<button type="button" class="tt-btn tt-btn-danger tt-btn-sm" data-exp-del="' + esc(e.id) + '">Xóa</button>' +
              '</div>'
            ) : '';
            return '<div class="tt-card" style="padding:10px;">' +
              '<div class="tt-between" style="align-items:flex-start;gap:8px;">' +
                '<div style="min-width:0;flex:1;">' +
                  '<div class="tt-row" style="gap:6px;"><strong>' + esc(e.title) + '</strong>' +
                    '<span class="tt-badge">' + esc(categoryLabel(e.category)) + '</span>' +
                    '<span class="tt-badge tt-badge-primary tt-tabular">' + esc(formatVnd(e.amountVnd)) + '</span></div>' +
                  '<div class="tt-muted" style="font-size:0.82rem;margin-top:4px;">Người trả: ' + esc(e.paidByDisplayName) + ' | Chia: ' + esc(e.splitMode === 'custom' ? 'Tùy chỉnh' : 'Chia đều') + '</div>' +
                  (splitSummary ? '<div class="tt-muted tt-tabular" style="font-size:0.78rem;margin-top:2px;">' + esc(splitSummary) + '</div>' : '') +
                  (e.note ? '<div class="tt-muted" style="font-size:0.8rem;margin-top:2px;">Ghi chú: ' + esc(e.note) + '</div>' : '') +
                '</div>' +
                actions +
              '</div>' +
            '</div>';
          }).join('') + '</div>') +
      '</div>';

      root.innerHTML = kpiHtml + balancesHtml + transfersHtml + ledgerHtml + (canEdit ? renderForm(editingExpense) : '');
      bindEvents();
    }

    function updateCustomDelta() {
      var modeEl = document.getElementById('tt-exp-mode');
      var deltaEl = document.getElementById('tt-exp-custom-delta');
      var submitEl = document.getElementById('tt-exp-submit');
      if (!modeEl || !deltaEl || !submitEl) return;
      if (modeEl.value !== 'custom') {
        submitEl.disabled = false;
        return;
      }
      var total = parseInt((document.getElementById('tt-exp-amount') || {}).value || '0', 10) || 0;
      var sum = 0;
      root.querySelectorAll('[data-exp-custom-uid]').forEach(function (inp) {
        sum += parseInt(inp.value || '0', 10) || 0;
      });
      var diff = total - sum;
      deltaEl.textContent = 'Chênh lệch: ' + formatVnd(diff);
      deltaEl.style.color = diff === 0 ? 'var(--success,#16a34a)' : 'var(--danger,#dc2626)';
      submitEl.disabled = diff !== 0 || total < 1;
    }

    function bindEvents() {
      root.querySelectorAll('[data-exp-edit]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          state.editingId = btn.getAttribute('data-exp-edit');
          render();
        });
      });

      root.querySelectorAll('[data-exp-del]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var id = btn.getAttribute('data-exp-del');
          if (!id || !window.confirm('Xác nhận xóa khoản chi này?')) return;
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/expenses/' + encodeURIComponent(id), {
            method: 'DELETE'
          }).then(function (res) {
            state.overview = res.overview;
            if (state.editingId === id) state.editingId = null;
            toast('Đã xóa khoản chi.');
            render();
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      });

      var cancelBtn = document.getElementById('tt-exp-cancel-edit');
      if (cancelBtn) {
        cancelBtn.addEventListener('click', function () {
          state.editingId = null;
          render();
        });
      }

      var modeEl = document.getElementById('tt-exp-mode');
      var amtEl = document.getElementById('tt-exp-amount');
      if (modeEl) {
        modeEl.addEventListener('change', function () {
          var eq = document.getElementById('tt-exp-equal-wrap');
          var cu = document.getElementById('tt-exp-custom-wrap');
          if (eq) eq.style.display = modeEl.value === 'equal' ? '' : 'none';
          if (cu) cu.style.display = modeEl.value === 'custom' ? '' : 'none';
          updateCustomDelta();
        });
      }
      if (amtEl) amtEl.addEventListener('input', updateCustomDelta);
      root.querySelectorAll('[data-exp-custom-uid]').forEach(function (inp) {
        inp.addEventListener('input', updateCustomDelta);
      });
      updateCustomDelta();

      var form = document.getElementById('tt-exp-form');
      if (form) {
        form.addEventListener('submit', function (ev) {
          ev.preventDefault();
          var title = (document.getElementById('tt-exp-title').value || '').trim();
          var category = document.getElementById('tt-exp-category').value;
          var amountVnd = parseInt(document.getElementById('tt-exp-amount').value || '0', 10);
          var paidByUserId = document.getElementById('tt-exp-payer').value;
          var stopId = document.getElementById('tt-exp-stop').value || null;
          var note = (document.getElementById('tt-exp-note').value || '').trim() || null;
          var splitMode = document.getElementById('tt-exp-mode').value;

          var payload = {
            title: title,
            category: category,
            amountVnd: amountVnd,
            paidByUserId: paidByUserId,
            stopId: stopId,
            note: note,
            splitMode: splitMode
          };

          if (splitMode === 'equal') {
            var ids = [];
            root.querySelectorAll('[data-exp-eq-uid]:checked').forEach(function (cb) {
              ids.push(cb.getAttribute('data-exp-eq-uid'));
            });
            if (ids.length === 0) {
              toast('Vui lòng chọn ít nhất 1 thành viên chia đều.', true);
              return;
            }
            payload.participantUserIds = ids;
          } else {
            var splits = [];
            var sum = 0;
            root.querySelectorAll('[data-exp-custom-uid]').forEach(function (inp) {
              var amt = parseInt(inp.value || '0', 10) || 0;
              sum += amt;
              splits.push({ userId: inp.getAttribute('data-exp-custom-uid'), amountVnd: amt });
            });
            if (sum !== amountVnd) {
              toast('Tổng phần chia tùy chỉnh phải bằng đúng số tiền khoản chi.', true);
              return;
            }
            payload.splits = splits;
          }

          var isEdit = Boolean(state.editingId);
          var url = '/api/trips/' + encodeURIComponent(tripId) + '/expenses' +
            (isEdit ? '/' + encodeURIComponent(state.editingId) : '');
          apiCall(url, {
            method: isEdit ? 'PATCH' : 'POST',
            body: payload
          }).then(function (res) {
            state.overview = res.overview;
            state.editingId = null;
            toast(isEdit ? 'Đã cập nhật khoản chi!' : 'Đã thêm khoản chi!');
            render();
          }).catch(function (err) {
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
