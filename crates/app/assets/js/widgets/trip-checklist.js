(function () {
  'use strict';

  var CATEGORIES = [
    { slug: 'trang-phuc', label: 'Trang phục' },
    { slug: 'giay-to', label: 'Giấy tờ' },
    { slug: 'y-te', label: 'Y tế' },
    { slug: 'thiet-bi', label: 'Thiết bị' },
    { slug: 'do-chung', label: 'Đồ chung' },
    { slug: 'binh-minh', label: 'Bình minh' }
  ];

  var TEMPLATES = [
    { key: 'bien', label: 'Mẫu đi biển' },
    { key: 'nui', label: 'Mẫu đi núi' },
    { key: 'phuot', label: 'Mẫu đi phượt' },
    { key: 'sunrise', label: 'Mẫu đón bình minh' }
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

  function categoryLabel(slug) {
    for (var i = 0; i < CATEGORIES.length; i++) {
      if (CATEGORIES[i].slug === slug) return CATEGORIES[i].label;
    }
    return slug || 'Đồ chung';
  }

  function init() {
    var root = document.getElementById('tt-checklist-card');
    if (!root) return;

    var tripId = root.getAttribute('data-trip-id') || '';
    if (!tripId) return;
    var canEdit = root.getAttribute('data-can-edit') === 'true' || root.getAttribute('data-can-edit') === '1';
    var currentUserId = root.getAttribute('data-current-user-id') || '';

    var state = {
      overview: null,
      editingId: null,
      loading: true,
      error: null
    };

    function load() {
      state.loading = true;
      render();
      apiCall('/api/trips/' + encodeURIComponent(tripId) + '/checklist').then(function (res) {
        state.overview = res;
        state.loading = false;
        state.error = null;
        render();
      }).catch(function (err) {
        state.loading = false;
        state.error = err && err.message ? err.message : 'Không thể tải checklist.';
        render();
      });
    }

    function applyTemplate(tplKey) {
      apiCall('/api/trips/' + encodeURIComponent(tripId) + '/checklist/template', {
        method: 'POST',
        body: { template: tplKey }
      }).then(function (res) {
        state.overview = res.overview;
        toast('Đã thêm ' + (res.addedCount || 0) + ' vật dụng (bỏ qua ' + (res.skippedCount || 0) + ' món trùng).');
        render();
      }).catch(function (err) {
        toast(err.message, true);
      });
    }

    function renderSunriseHint(hint) {
      if (!hint || !hint.hasSunriseStop) return '';
      var stops = (hint.triggerStopNames || []).join(', ');
      var sugCount = (hint.suggestions || []).length;
      return '<div class="tt-card" style="margin-bottom:12px;padding:10px;border-color:var(--accent,#d97706);">' +
        '<div class="tt-between" style="gap:8px;flex-wrap:wrap;">' +
          '<div><strong>Gợi ý chuẩn bị đón bình minh</strong>' +
            '<div class="tt-muted" style="font-size:0.84rem;">Phát hiện điểm dừng sớm: ' + esc(stops) +
              (sugCount > 0 ? ' (còn ' + sugCount + ' món gợi ý chưa thêm)' : ' (đã có đủ món gợi ý)') + '</div></div>' +
          (canEdit && sugCount > 0 ? '<button type="button" class="tt-btn tt-btn-primary tt-btn-sm" id="tt-cl-apply-sunrise">Áp dụng mẫu bình minh</button>' : '') +
        '</div>' +
      '</div>';
    }

    function renderForm(editingItem) {
      var participants = (state.overview && state.overview.participants) || [];
      var isEdit = Boolean(editingItem);
      var titleVal = isEdit ? editingItem.title : '';
      var catVal = isEdit ? editingItem.category : 'do-chung';
      var qtyVal = isEdit ? editingItem.quantity : 1;
      var assigneeVal = isEdit ? (editingItem.assignedToUserId || '') : '';

      var catOpts = CATEGORIES.map(function (c) {
        return '<option value="' + esc(c.slug) + '"' + (c.slug === catVal ? ' selected' : '') + '>' + esc(c.label) + '</option>';
      }).join('');

      var assigneeOpts = '<option value="">-- Đồ chung (chưa phân công) --</option>' + participants.map(function (p) {
        return '<option value="' + esc(p.userId) + '"' + (p.userId === assigneeVal ? ' selected' : '') + '>' + esc(p.displayName) + '</option>';
      }).join('');

      return '<form id="tt-cl-form" class="tt-card" style="margin-top:12px;padding:12px;">' +
        '<div class="tt-between" style="margin-bottom:8px;">' +
          '<strong>' + (isEdit ? 'Sửa vật dụng' : 'Thêm vật dụng mới') + '</strong>' +
          (isEdit ? '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-cl-cancel-edit">Hủy</button>' : '') +
        '</div>' +
        '<div class="tt-grid-2">' +
          '<div class="tt-field"><label class="tt-label">Tên vật dụng</label>' +
            '<input type="text" id="tt-cl-title" class="tt-input" maxlength="160" required value="' + esc(titleVal) + '" placeholder="Ví dụ: Áo khoác gió"></div>' +
          '<div class="tt-field"><label class="tt-label">Danh mục</label>' +
            '<select id="tt-cl-category" class="tt-select">' + catOpts + '</select></div>' +
          '<div class="tt-field"><label class="tt-label">Số lượng</label>' +
            '<input type="number" id="tt-cl-qty" class="tt-input" min="1" max="999" step="1" value="' + esc(qtyVal) + '"></div>' +
          '<div class="tt-field"><label class="tt-label">Phân công cho</label>' +
            '<select id="tt-cl-assignee" class="tt-select">' + assigneeOpts + '</select></div>' +
        '</div>' +
        '<button type="submit" class="tt-btn tt-btn-primary tt-btn-sm" style="margin-top:8px;">' + (isEdit ? 'Lưu vật dụng' : 'Thêm vào checklist') + '</button>' +
      '</form>';
    }

    function render() {
      if (state.loading) {
        root.innerHTML = '<div class="tt-muted">Đang tải danh sách đồ mang...</div>';
        return;
      }
      if (state.error) {
        root.innerHTML = '<div class="tt-muted" style="color:var(--danger,#dc2626);">' + esc(state.error) + '</div>';
        return;
      }

      var ov = state.overview || {};
      var items = ov.items || [];
      var doneCount = items.filter(function (it) { return it.checked; }).length;

      var headerHtml = '<div class="tt-between" style="margin-bottom:10px;flex-wrap:wrap;gap:8px;">' +
        '<div><strong style="font-size:1.05rem;">Danh sách đồ mang (Checklist)</strong>' +
          '<div class="tt-muted tt-tabular" style="font-size:0.85rem;">Đã chuẩn bị: ' + doneCount + ' / ' + items.length + ' món</div></div>' +
        (canEdit ? '<div class="tt-row" style="gap:6px;flex-wrap:wrap;">' + TEMPLATES.map(function (t) {
          return '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-cl-tpl="' + esc(t.key) + '">' + esc(t.label) + '</button>';
        }).join('') + '</div>' : '') +
      '</div>';

      var hintHtml = renderSunriseHint(ov.sunriseHint);

      var editingItem = null;
      if (state.editingId) {
        for (var i = 0; i < items.length; i++) {
          if (items[i].id === state.editingId) { editingItem = items[i]; break; }
        }
      }

      var listHtml = items.length === 0
        ? '<div class="tt-muted">Chưa có vật dụng nào trong danh sách.</div>'
        : '<div class="tt-stack" style="gap:6px;">' + items.map(function (it) {
          var canToggle = canEdit || (it.assignedToUserId && it.assignedToUserId === currentUserId);
          var actions = canEdit ? (
            '<div class="tt-row" style="gap:6px;flex-shrink:0;">' +
              '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-cl-edit="' + esc(it.id) + '">Sửa</button>' +
              '<button type="button" class="tt-btn tt-btn-danger tt-btn-sm" data-cl-del="' + esc(it.id) + '">Xóa</button>' +
            '</div>'
          ) : '';

          return '<div class="tt-between" style="padding:8px 10px;border:1px solid var(--border);border-radius:8px;gap:8px;">' +
            '<label class="tt-row" style="gap:8px;flex:1;min-width:0;cursor:' + (canToggle ? 'pointer' : 'default') + ';">' +
              '<input type="checkbox" data-cl-toggle="' + esc(it.id) + '"' + (it.checked ? ' checked' : '') + (canToggle ? '' : ' disabled') + '>' +
              '<span style="' + (it.checked ? 'text-decoration:line-through;opacity:0.65;' : '') + '">' +
                '<strong>' + esc(it.title) + '</strong>' +
                (it.quantity > 1 ? ' <span class="tt-tabular">x' + esc(it.quantity) + '</span>' : '') +
              '</span>' +
              '<span class="tt-badge">' + esc(categoryLabel(it.category)) + '</span>' +
              (it.assignedToDisplayName ? '<span class="tt-badge tt-badge-primary">' + esc(it.assignedToDisplayName) + '</span>' : '') +
            '</label>' +
            actions +
          '</div>';
        }).join('') + '</div>';

      root.innerHTML = headerHtml + hintHtml + listHtml + (canEdit ? renderForm(editingItem) : '');
      bindEvents();
    }

    function bindEvents() {
      root.querySelectorAll('[data-cl-tpl]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          applyTemplate(btn.getAttribute('data-cl-tpl'));
        });
      });

      var sunriseBtn = document.getElementById('tt-cl-apply-sunrise');
      if (sunriseBtn) {
        sunriseBtn.addEventListener('click', function () { applyTemplate('sunrise'); });
      }

      root.querySelectorAll('[data-cl-toggle]').forEach(function (cb) {
        cb.addEventListener('change', function () {
          var id = cb.getAttribute('data-cl-toggle');
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/checklist/' + encodeURIComponent(id), {
            method: 'PATCH',
            body: { checked: cb.checked }
          }).then(function (res) {
            state.overview = res.overview;
            render();
          }).catch(function (err) {
            cb.checked = !cb.checked;
            toast(err.message, true);
          });
        });
      });

      root.querySelectorAll('[data-cl-edit]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          state.editingId = btn.getAttribute('data-cl-edit');
          render();
        });
      });

      root.querySelectorAll('[data-cl-del]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var id = btn.getAttribute('data-cl-del');
          if (!id || !window.confirm('Xóa vật dụng này khỏi checklist?')) return;
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/checklist/' + encodeURIComponent(id), {
            method: 'DELETE'
          }).then(function (res) {
            state.overview = res.overview;
            if (state.editingId === id) state.editingId = null;
            toast('Đã xóa vật dụng.');
            render();
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      });

      var cancelBtn = document.getElementById('tt-cl-cancel-edit');
      if (cancelBtn) {
        cancelBtn.addEventListener('click', function () {
          state.editingId = null;
          render();
        });
      }

      var form = document.getElementById('tt-cl-form');
      if (form) {
        form.addEventListener('submit', function (ev) {
          ev.preventDefault();
          var title = (document.getElementById('tt-cl-title').value || '').trim();
          var category = document.getElementById('tt-cl-category').value;
          var quantity = parseInt(document.getElementById('tt-cl-qty').value || '1', 10);
          var assignedToUserId = document.getElementById('tt-cl-assignee').value || null;
          var isEdit = Boolean(state.editingId);
          var url = '/api/trips/' + encodeURIComponent(tripId) + '/checklist' +
            (isEdit ? '/' + encodeURIComponent(state.editingId) : '');
          apiCall(url, {
            method: isEdit ? 'PATCH' : 'POST',
            body: {
              title: title,
              category: category,
              quantity: quantity,
              assignedToUserId: assignedToUserId
            }
          }).then(function (res) {
            state.overview = res.overview;
            state.editingId = null;
            toast(isEdit ? 'Đã cập nhật vật dụng!' : 'Đã thêm vật dụng!');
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
