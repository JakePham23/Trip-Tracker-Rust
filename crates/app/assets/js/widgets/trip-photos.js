(function () {
  'use strict';

  var POSTER_FORMATS = [
    { value: 'story', label: 'Story (9:16)' },
    { value: 'square', label: 'Vuông (1:1)' }
  ];

  var POSTER_THEMES = [
    { value: 'bien', label: 'Biển xanh' },
    { value: 'hoang-hon', label: 'Hoàng hôn' },
    { value: 'toi-gian', label: 'Tối giản' }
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

  function buildPosterUrl(tripId, format, theme, shareToken) {
    var url = '/api/trips/' + encodeURIComponent(tripId) + '/poster?format=' +
      encodeURIComponent(format) + '&theme=' + encodeURIComponent(theme);
    if (shareToken) url += '&shareToken=' + encodeURIComponent(shareToken);
    return url;
  }

  function mountPosterControls(el) {
    var tripId = el.getAttribute('data-trip-id') || '';
    if (!tripId) return;
    var shareToken = el.getAttribute('data-share-token') || '';
    var format = 'story';
    var theme = 'bien';

    function renderPoster() {
      var url = buildPosterUrl(tripId, format, theme, shareToken);
      var fmtOpts = POSTER_FORMATS.map(function (f) {
        return '<option value="' + esc(f.value) + '"' + (f.value === format ? ' selected' : '') + '>' + esc(f.label) + '</option>';
      }).join('');
      var thOpts = POSTER_THEMES.map(function (t) {
        return '<option value="' + esc(t.value) + '"' + (t.value === theme ? ' selected' : '') + '>' + esc(t.label) + '</option>';
      }).join('');

      el.innerHTML =
        '<div class="tt-between" style="margin-bottom:10px;flex-wrap:wrap;gap:8px;">' +
          '<strong>Poster lịch trình (SVG)</strong>' +
          '<div class="tt-row" style="gap:6px;flex-wrap:wrap;">' +
            '<select class="tt-select" data-poster-format style="width:auto;">' + fmtOpts + '</select>' +
            '<select class="tt-select" data-poster-theme style="width:auto;">' + thOpts + '</select>' +
            '<a class="tt-btn tt-btn-primary tt-btn-sm" href="' + esc(url) + '" download="trip-poster-' + esc(format) + '.svg">Tải SVG</a>' +
          '</div>' +
        '</div>' +
        '<div style="text-align:center;background:var(--surface-2,rgba(0,0,0,0.03));border-radius:10px;padding:10px;">' +
          '<img src="' + esc(url) + '" alt="Xem trước poster chuyến đi" style="max-width:100%;max-height:420px;border-radius:8px;">' +
        '</div>';

      var fSel = el.querySelector('[data-poster-format]');
      var tSel = el.querySelector('[data-poster-theme]');
      if (fSel) fSel.addEventListener('change', function () { format = fSel.value; renderPoster(); });
      if (tSel) tSel.addEventListener('change', function () { theme = tSel.value; renderPoster(); });
    }

    renderPoster();
  }

  function initPhotos() {
    var root = document.getElementById('tt-photos-card');
    if (!root) return;

    var tripId = root.getAttribute('data-trip-id') || '';
    if (!tripId) return;
    var canEdit = root.getAttribute('data-can-edit') === 'true' || root.getAttribute('data-can-edit') === '1';
    var canManage = root.getAttribute('data-can-manage') === 'true' || root.getAttribute('data-can-manage') === '1';
    var currentUserId = root.getAttribute('data-current-user-id') || '';
    var shareToken = root.getAttribute('data-share-token') || '';

    var state = {
      photos: [],
      stops: [],
      dailyLimit: 30,
      uploadedToday: 0,
      remainingToday: 30,
      lightboxPhoto: null,
      uploading: false,
      loading: true,
      error: null
    };

    function load() {
      state.loading = true;
      render();
      var url = '/api/trips/' + encodeURIComponent(tripId) + '/photos' +
        (shareToken ? '?shareToken=' + encodeURIComponent(shareToken) : '');
      var tripUrl = '/api/trips/' + encodeURIComponent(tripId);
      Promise.all([
        apiCall(url),
        canEdit ? apiCall(tripUrl).catch(function () { return null; }) : Promise.resolve(null)
      ]).then(function (results) {
        var res = results[0] || {};
        state.photos = res.photos || [];
        state.dailyLimit = res.dailyUploadLimit || 30;
        state.uploadedToday = res.uploadedTodayCount || 0;
        state.remainingToday = res.remainingToday != null ? res.remainingToday : 30;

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
        state.error = err && err.message ? err.message : 'Không thể tải album ảnh.';
        render();
      });
    }

    function renderLightbox() {
      var p = state.lightboxPhoto;
      if (!p) return '';
      var fullSrc = p.signedFullUrl || p.fullUrl || ('/api/media/' + encodeURIComponent(p.id) + '?variant=full');
      return '<div id="tt-photo-lightbox" role="dialog" aria-modal="true" style="position:fixed;inset:0;z-index:9999;background:rgba(0,0,0,0.82);display:flex;align-items:center;justify-content:center;padding:16px;">' +
        '<div class="tt-card" style="max-width:860px;width:100%;max-height:90vh;overflow:auto;padding:12px;">' +
          '<div class="tt-between" style="margin-bottom:8px;">' +
            '<strong>' + esc(p.caption || 'Ảnh hành trình') + '</strong>' +
            '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-photo-lb-close">Đóng</button>' +
          '</div>' +
          '<img src="' + esc(fullSrc) + '" alt="' + esc(p.caption || 'Ảnh chuyến đi') + '" style="width:100%;max-height:68vh;object-fit:contain;border-radius:8px;">' +
          '<div class="tt-muted tt-tabular" style="font-size:0.82rem;margin-top:8px;">' +
            'Đăng bởi: ' + esc(p.uploadedByName || 'Thành viên') +
            (p.stopLabel ? ' | Điểm dừng: ' + esc(p.stopLabel) : '') +
            ' | ' + esc(p.width) + 'x' + esc(p.height) +
          '</div>' +
        '</div>' +
      '</div>';
    }

    function render() {
      if (state.loading) {
        root.innerHTML = '<div class="tt-muted">Đang tải album ảnh...</div>';
        return;
      }
      if (state.error) {
        root.innerHTML = '<div class="tt-muted" style="color:var(--danger,#dc2626);">' + esc(state.error) + '</div>';
        return;
      }

      var headerHtml = '<div class="tt-between" style="margin-bottom:10px;flex-wrap:wrap;gap:8px;">' +
        '<div><strong style="font-size:1.05rem;">Album ảnh chuyến đi</strong>' +
          '<div class="tt-muted tt-tabular" style="font-size:0.85rem;">' + state.photos.length + ' ảnh</div></div>' +
        (canEdit ? '<span class="tt-badge tt-tabular">Hạn mức hôm nay: ' + esc(state.uploadedToday) + ' / ' + esc(state.dailyLimit) + ' (còn ' + esc(state.remainingToday) + ')</span>' : '') +
      '</div>';

      var uploadHtml = '';
      if (canEdit) {
        var stopOpts = '<option value="">-- Không gắn điểm dừng --</option>' + state.stops.map(function (s) {
          return '<option value="' + esc(s.id) + '">' + esc(s.label) + '</option>';
        }).join('');
        uploadHtml = '<form id="tt-photo-upload-form" class="tt-card" style="margin-bottom:12px;padding:10px;">' +
          '<div class="tt-grid-2">' +
            '<div class="tt-field"><label class="tt-label">Chọn ảnh (JPEG, PNG, WebP, GIF, AVIF, tối đa 10 MB)</label>' +
              '<input type="file" id="tt-photo-file" class="tt-input" accept="image/jpeg,image/png,image/webp,image/gif,image/avif" required></div>' +
            '<div class="tt-field"><label class="tt-label">Điểm dừng (tùy chọn)</label>' +
              '<select id="tt-photo-stop" class="tt-select">' + stopOpts + '</select></div>' +
          '</div>' +
          '<div class="tt-field" style="margin-top:6px;"><label class="tt-label">Chú thích (tối đa 240 ký tự)</label>' +
            '<input type="text" id="tt-photo-caption" class="tt-input" maxlength="240" placeholder="Khoảnh khắc đáng nhớ..."></div>' +
          '<button type="submit" class="tt-btn tt-btn-primary tt-btn-sm" style="margin-top:8px;"' + (state.uploading || state.remainingToday <= 0 ? ' disabled' : '') + '>' +
            (state.uploading ? 'Đang tải lên...' : 'Tải ảnh lên') +
          '</button>' +
        '</form>';
      }

      var galleryHtml = state.photos.length === 0
        ? '<div class="tt-muted">Chưa có ảnh nào trong chuyến đi.</div>'
        : '<div style="display:grid;grid-template-columns:repeat(auto-fill,minmax(160px,1fr));gap:10px;">' +
          state.photos.map(function (p) {
            var thumbSrc = p.signedThumbUrl || p.thumbUrl || ('/api/media/' + encodeURIComponent(p.id) + '?variant=thumb');
            var canDelete = canManage || (canEdit && p.uploadedBy === currentUserId);
            return '<div class="tt-card" style="padding:6px;display:flex;flex-direction:column;gap:6px;">' +
              '<button type="button" data-photo-open="' + esc(p.id) + '" style="border:0;padding:0;background:none;cursor:pointer;display:block;">' +
                '<img src="' + esc(thumbSrc) + '" alt="' + esc(p.caption || 'Ảnh hành trình') + '" loading="lazy" style="width:100%;height:130px;object-fit:cover;border-radius:6px;display:block;">' +
              '</button>' +
              (p.caption ? '<div style="font-size:0.82rem;line-height:1.3;">' + esc(p.caption) + '</div>' : '') +
              '<div class="tt-between" style="font-size:0.75rem;">' +
                '<span class="tt-muted">' + esc(p.uploadedByName || 'Thành viên') + '</span>' +
                (canDelete ? '<button type="button" class="tt-btn tt-btn-danger tt-btn-sm" data-photo-del="' + esc(p.id) + '">Xóa</button>' : '') +
              '</div>' +
            '</div>';
          }).join('') +
        '</div>';

      root.innerHTML = headerHtml + uploadHtml + galleryHtml + renderLightbox();
      bindEvents();
    }

    function bindEvents() {
      var form = document.getElementById('tt-photo-upload-form');
      if (form) {
        form.addEventListener('submit', function (ev) {
          ev.preventDefault();
          var fileInput = document.getElementById('tt-photo-file');
          var file = fileInput && fileInput.files && fileInput.files[0];
          if (!file) return;

          var fd = new FormData();
          fd.append('file', file);
          var cap = (document.getElementById('tt-photo-caption').value || '').trim();
          if (cap) fd.append('caption', cap);
          var sid = document.getElementById('tt-photo-stop').value || '';
          if (sid) fd.append('stopId', sid);

          state.uploading = true;
          render();
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/photos', {
            method: 'POST',
            body: fd
          }).then(function (res) {
            state.uploading = false;
            if (res && res.photo) state.photos.unshift(res.photo);
            state.uploadedToday += 1;
            state.remainingToday = Math.max(0, state.remainingToday - 1);
            toast('Đã tải ảnh lên thành công!');
            render();
          }).catch(function (err) {
            state.uploading = false;
            toast(err.message, true);
            render();
          });
        });
      }

      root.querySelectorAll('[data-photo-open]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var id = btn.getAttribute('data-photo-open');
          for (var i = 0; i < state.photos.length; i++) {
            if (state.photos[i].id === id) {
              state.lightboxPhoto = state.photos[i];
              render();
              break;
            }
          }
        });
      });

      var lbClose = document.getElementById('tt-photo-lb-close');
      var lb = document.getElementById('tt-photo-lightbox');
      if (lbClose) {
        lbClose.addEventListener('click', function () {
          state.lightboxPhoto = null;
          render();
        });
      }
      if (lb) {
        lb.addEventListener('click', function (ev) {
          if (ev.target === lb) {
            state.lightboxPhoto = null;
            render();
          }
        });
      }

      root.querySelectorAll('[data-photo-del]').forEach(function (btn) {
        btn.addEventListener('click', function () {
          var id = btn.getAttribute('data-photo-del');
          if (!id || !window.confirm('Xác nhận xóa ảnh này?')) return;
          apiCall('/api/trips/' + encodeURIComponent(tripId) + '/photos/' + encodeURIComponent(id), {
            method: 'DELETE'
          }).then(function () {
            state.photos = state.photos.filter(function (p) { return p.id !== id; });
            if (state.lightboxPhoto && state.lightboxPhoto.id === id) state.lightboxPhoto = null;
            toast('Đã xóa ảnh.');
            render();
          }).catch(function (err) {
            toast(err.message, true);
          });
        });
      });
    }

    load();
  }

  function initAll() {
    initPhotos();
    var posterCard = document.getElementById('tt-poster-card');
    if (posterCard) mountPosterControls(posterCard);
    document.querySelectorAll('[data-tt-poster-widget]').forEach(function (el) {
      if (el !== posterCard) mountPosterControls(el);
    });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initAll);
  } else {
    initAll();
  }
})();
