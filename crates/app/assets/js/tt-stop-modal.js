(function () {
  var __stopsCtx = { tripId: '', canEdit: false, hideCosts: false, stops: [] };
  var __modalState = { open: false, stopId: '', tab: 'notes', editing: false, closing: false };
  window.__ttPlaceDetailCache = window.__ttPlaceDetailCache || {};

  function loadStopsCtx() {
    var el = document.getElementById('tt-stops-data');
    if (!el) return;
    try {
      var parsed = JSON.parse(el.textContent || '{}');
      if (parsed && Array.isArray(parsed.stops)) __stopsCtx = parsed;
    } catch (_) {}
  }

  function safeHttpUrl(u) {
    if (!u || typeof u !== 'string') return '';
    var t = u.trim();
    return (t.indexOf('https://') === 0 || t.indexOf('http://') === 0) ? t : '';
  }

  function renderStarsText(n) {
    if (!n || n < 1) return '';
    var out = '';
    for (var i = 1; i <= 5; i++) out += (i <= n ? '★' : '☆');
    return out + ' (' + n + '/5)';
  }

  function formatFactVal(val) {
    if (typeof val === 'string') return val;
    if (typeof val === 'number' || typeof val === 'boolean') return String(val);
    try { return JSON.stringify(val); } catch (_) { return ''; }
  }

  function factLabel(k) {
    var map = {
      opening_hours: 'Giờ mở cửa',
      ticket_price: 'Giá vé',
      best_time: 'Thời điểm đẹp',
      access: 'Di chuyển & Gửi xe',
      rules: 'Lưu ý an toàn',
      address: 'Địa chỉ',
      duration: 'Thời lượng gợi ý',
      highlight: 'Điểm nổi bật'
    };
    return map[k] || String(k || '').replace(/_/g, ' ');
  }

  function safeMdxHtml(raw) {
    if (!raw) return '';
    return raw.split(/\n{2,}/).slice(0, 8).map(function (chunk) {
      var t = chunk.trim();
      if (!t) return '';
      if (t.indexOf('## ') === 0) return '<h4 style="margin:8px 0 4px;font-size:0.98rem;">' + ttEsc(t.slice(3)) + '</h4>';
      if (t.indexOf('### ') === 0) return '<h4 style="margin:8px 0 4px;font-size:0.94rem;">' + ttEsc(t.slice(4)) + '</h4>';
      return '<p style="margin:0 0 8px;font-size:0.88rem;line-height:1.55;">' + ttEsc(t.replace(/\*\*/g, '')) + '</p>';
    }).join('');
  }

  function syncDomCardFromStop(stop) {
    var card = document.querySelector('.tt-stop-card[data-stop-id="' + stop.id + '"]');
    if (card) {
      var noteEl = card.querySelector('.tt-stop-note');
      if (stop.note) {
        if (!noteEl) {
          noteEl = document.createElement('p');
          noteEl.className = 'tt-stop-note';
          var head = card.querySelector('.tt-stop-head');
          if (head) head.insertAdjacentElement('afterend', noteEl);
        }
        noteEl.textContent = stop.note;
      } else if (noteEl) {
        noteEl.remove();
      }
      var statusChip = card.querySelector('[data-stop-status-chip]');
      if (statusChip) {
        statusChip.textContent = stop.status === 'done' ? 'Đã đi' : (stop.status === 'skipped' ? 'Bỏ qua' : 'Dự kiến');
        statusChip.style.display = stop.status === 'done' ? '' : 'none';
      }
    }

    var row = document.querySelector('.tt-sheet-stop-row[data-sheet-stop-id="' + stop.id + '"]');
    if (row) {
      row.classList.toggle('is-done', stop.status === 'done');
      var sBtn = row.querySelector('[data-sheet-status-btn]');
      if (sBtn) {
        sBtn.classList.toggle('is-done', stop.status === 'done');
        sBtn.textContent = stop.status === 'done' ? '✓ Đã đi' : (stop.status === 'skipped' ? 'Bỏ qua' : '○ Dự kiến');
      }
      var sBadge = row.querySelector('[data-sheet-status-badge]');
      if (sBadge) {
        sBadge.textContent = stop.status === 'done' ? 'Đã đi' : (stop.status === 'skipped' ? 'Bỏ qua' : 'Dự kiến');
      }
      var sNote = row.querySelector('[data-sheet-note-text]');
      if (sNote) sNote.textContent = stop.note || '';
      var sChips = row.querySelector('[data-sheet-note-chips]');
      if (sChips) {
        var chipParts = [];
        if (stop.photoTips) chipParts.push('<span class="tt-badge">Góc chụp</span>');
        if (stop.trendIdea) chipParts.push('<span class="tt-badge">Trend</span>');
        if (stop.personalRating > 0) chipParts.push('<span class="tt-badge" style="color:var(--warning);border-color:var(--warning);">★ ' + stop.personalRating + '/5</span>');
        sChips.innerHTML = chipParts.join('');
      }
    }

    var total = __stopsCtx.stops.length;
    var doneCount = __stopsCtx.stops.filter(function (s) { return s.status === 'done'; }).length;
    var pct = total > 0 ? Math.round((doneCount * 100) / total) : 0;
    var doneTxt = document.querySelector('[data-trip-done-text]');
    if (doneTxt) doneTxt.textContent = doneCount + '/' + total + ' điểm';
    var doneBar = document.querySelector('[data-trip-done-bar]');
    if (doneBar) doneBar.style.width = pct + '%';
    var sheetDone = document.querySelector('[data-sheet-done-counter]');
    if (sheetDone) sheetDone.textContent = doneCount + '/' + total + ' đã đi';
  }

  function renderPlaceTabHtml(detail) {
    if (!detail) return '<p class="tt-muted" style="margin:0;">Đang tải bài viết &amp; thông tin địa điểm...</p>';
    if (detail.__error) return '<p class="tt-muted" style="margin:0;">Không tải được thông tin chi tiết từ thư viện.</p>';
    var parts = [];
    if (detail.content && detail.content.summary) {
      parts.push('<div class="tt-note-item"><div class="tt-note-label">Tóm tắt biên tập</div><div>' + ttEsc(detail.content.summary) + '</div></div>');
    }
    if (Array.isArray(detail.facts) && detail.facts.length > 0) {
      parts.push('<div><div class="tt-note-label" style="margin-bottom:6px;">Thông tin nhanh đã xác minh</div><div class="tt-fact-grid">' +
        detail.facts.slice(0, 8).map(function (f) {
          return '<div class="tt-fact-box"><div class="tt-note-label">' + ttEsc(factLabel(f.key)) + '</div><div style="font-size:0.86rem;font-weight:600;">' + ttEsc(formatFactVal(f.value)) + '</div></div>';
        }).join('') + '</div></div>');
    }
    if (detail.reviewDigest) {
      var rd = detail.reviewDigest;
      var listBlock = function (title, arr) {
        if (!Array.isArray(arr) || arr.length === 0) return '';
        return '<div class="tt-note-item"><div class="tt-note-label">' + title + '</div><ul style="margin:4px 0 0;padding-left:18px;font-size:0.86rem;">' +
          arr.slice(0, 4).map(function (x) { return '<li>' + ttEsc(typeof x === 'string' ? x : (x.text || '')) + '</li>'; }).join('') + '</ul></div>';
      };
      parts.push(listBlock('Ưu điểm nổi bật', rd.pros));
      parts.push(listBlock('Lưu ý thực tế', rd.cons));
      parts.push(listBlock('Mẹo tham quan', rd.tips));
    }
    if (detail.content && detail.content.bodyMdx) {
      parts.push('<div class="tt-note-item"><div class="tt-note-label">Bài viết chi tiết</div>' + safeMdxHtml(detail.content.bodyMdx) + '</div>');
    }
    if (parts.length === 0) {
      parts.push('<p class="tt-muted" style="margin:0;">Chưa có bài viết biên tập cho địa điểm này.</p>');
    }
    return parts.join('');
  }

  function ensurePlaceDetail(placeId) {
    if (!placeId || window.__ttPlaceDetailCache[placeId]) return;
    window.__ttPlaceDetailCache[placeId] = null;
    fetch('/api/places/' + encodeURIComponent(placeId) + '/detail', { credentials: 'same-origin' })
      .then(function (r) { return r.ok ? r.json() : Promise.reject(new Error('HTTP ' + r.status)); })
      .then(function (data) {
        window.__ttPlaceDetailCache[placeId] = data;
        if (__modalState.open && __modalState.tab === 'place') renderModal();
      })
      .catch(function () {
        window.__ttPlaceDetailCache[placeId] = { __error: true };
        if (__modalState.open && __modalState.tab === 'place') renderModal();
      });
  }

  function renderModal() {
    var root = document.getElementById('tt-stop-modal');
    if (!root) return;
    if (!__modalState.open) {
      root.classList.remove('is-open');
      root.setAttribute('aria-hidden', 'true');
      root.innerHTML = '';
      return;
    }
    var idx = __stopsCtx.stops.findIndex(function (s) { return s.id === __modalState.stopId; });
    if (idx < 0) return;
    var stop = __stopsCtx.stops[idx];
    var total = __stopsCtx.stops.length;

    var mapsHref = safeHttpUrl(stop.mapUrl)
      || ((typeof stop.lat === 'number' && typeof stop.lng === 'number')
        ? ('https://www.google.com/maps/search/?api=1&query=' + stop.lat + ',' + stop.lng)
        : ('https://www.google.com/maps/search/?api=1&query=' + encodeURIComponent(stop.name + (stop.placeArea ? ' ' + stop.placeArea : ''))));
    var tiktokHref = 'https://www.tiktok.com/search?q=' + encodeURIComponent(stop.name + (stop.placeArea ? ' ' + stop.placeArea : '') + ' review');
    var ytHref = 'https://www.youtube.com/results?search_query=' + encodeURIComponent(stop.name + (stop.placeArea ? ' ' + stop.placeArea : '') + ' review');
    var refHref = safeHttpUrl(stop.referenceUrl);

    var bodyHtml = '';
    if (__modalState.tab === 'place' && stop.placeId) {
      ensurePlaceDetail(stop.placeId);
      bodyHtml = renderPlaceTabHtml(window.__ttPlaceDetailCache[stop.placeId]);
    } else {
      var heroHtml = stop.heroUrl
        ? '<img class="tt-modal-hero" src="' + ttEsc(stop.heroUrl) + '" alt="' + ttEsc(stop.name) + '" onerror="this.style.display=\'none\'">'
        : '';

      var legHtml = (stop.originName || stop.destinationName || stop.transportMode)
        ? '<div class="tt-note-item"><div class="tt-note-label">Chặng di chuyển</div><div style="font-size:0.88rem;">' +
          (stop.transportMode ? '<span class="tt-badge" style="margin-right:6px;">' + ttEsc(stop.transportMode) + '</span>' : '') +
          ttEsc(stop.originName || 'Điểm xuất phát') + ' → ' + ttEsc(stop.destinationName || stop.name) +
          '</div></div>'
        : '';

      var notesHtml = '';
      if (__modalState.editing && __stopsCtx.canEdit) {
        var curRating = stop.personalRating || 0;
        notesHtml =
          '<form id="tt-stop-notes-form" class="tt-note-card">' +
            '<div class="tt-between"><strong>Chỉnh sửa ghi chú điểm dừng</strong>' +
            '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-cancel-edit-btn">Hủy</button></div>' +
            '<div class="tt-field" style="margin-bottom:8px;"><label class="tt-label" for="tt-f-note">Ghi chú lịch trình</label>' +
              '<textarea class="tt-textarea" style="min-height:76px;" id="tt-f-note">' + ttEsc(stop.note || '') + '</textarea></div>' +
            '<div class="tt-field" style="margin-bottom:8px;"><label class="tt-label" for="tt-f-photo">Mẹo chụp ảnh</label>' +
              '<input class="tt-input" id="tt-f-photo" value="' + ttEsc(stop.photoTips || '') + '" placeholder="Góc máy, giờ nắng đẹp..."></div>' +
            '<div class="tt-field" style="margin-bottom:8px;"><label class="tt-label" for="tt-f-trend">Ý tưởng trend / video</label>' +
              '<input class="tt-input" id="tt-f-trend" value="' + ttEsc(stop.trendIdea || '') + '" placeholder="Transition, nhạc nền, góc quay..."></div>' +
            '<div class="tt-field" style="margin-bottom:8px;"><label class="tt-label" for="tt-f-ref">Link tham khảo (https://...)</label>' +
              '<input class="tt-input" id="tt-f-ref" type="url" value="' + ttEsc(stop.referenceUrl || '') + '" placeholder="https://..."></div>' +
            '<div class="tt-field" style="margin-bottom:8px;"><label class="tt-label" for="tt-f-review">Đánh giá cá nhân</label>' +
              '<textarea class="tt-textarea" style="min-height:68px;" id="tt-f-review">' + ttEsc(stop.personalReview || '') + '</textarea></div>' +
            '<div class="tt-field" style="margin-bottom:8px;"><span class="tt-label">Chấm điểm (1–5 sao)</span>' +
              '<div class="tt-star-row" id="tt-star-picker" data-rating="' + curRating + '">' +
                [1, 2, 3, 4, 5].map(function (n) {
                  return '<button type="button" class="tt-star-btn ' + (n <= curRating ? 'is-on' : '') + '" data-star="' + n + '">★</button>';
                }).join('') +
                '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" data-star="0">Bỏ chọn</button>' +
              '</div></div>' +
            '<button type="submit" class="tt-btn tt-btn-primary" id="tt-save-notes-btn">Lưu ghi chú</button>' +
          '</form>';
      } else {
        var items = [];
        if (stop.note) items.push('<div class="tt-note-item"><div class="tt-note-label">Ghi chú lịch trình</div><div style="font-size:0.9rem;white-space:pre-line;">' + ttEsc(stop.note) + '</div></div>');
        if (stop.photoTips) items.push('<div class="tt-note-item"><div class="tt-note-label">Mẹo chụp ảnh</div><div style="font-size:0.88rem;">' + ttEsc(stop.photoTips) + '</div></div>');
        if (stop.trendIdea) items.push('<div class="tt-note-item"><div class="tt-note-label">Ý tưởng trend / video</div><div style="font-size:0.88rem;">' + ttEsc(stop.trendIdea) + '</div></div>');
        if (refHref) items.push('<div class="tt-note-item"><div class="tt-note-label">Link tham khảo</div><a href="' + ttEsc(refHref) + '" target="_blank" rel="noopener noreferrer" style="word-break:break-all;font-size:0.86rem;">' + ttEsc(refHref) + ' ↗</a></div>');
        if (stop.personalReview || stop.personalRating > 0) {
          items.push('<div class="tt-note-item"><div class="tt-note-label">Đánh giá cá nhân</div>' +
            (stop.personalRating > 0 ? '<div style="color:var(--warning);font-weight:700;margin-bottom:4px;">' + ttEsc(renderStarsText(stop.personalRating)) + '</div>' : '') +
            (stop.personalReview ? '<div style="font-size:0.88rem;white-space:pre-line;">' + ttEsc(stop.personalReview) + '</div>' : '') +
            '</div>');
        }
        if (items.length === 0) {
          items.push('<p class="tt-muted" style="margin:0;font-size:0.88rem;">Chưa có ghi chú cá nhân cho điểm dừng này.</p>');
        }
        notesHtml =
          '<div class="tt-note-card">' +
            '<div class="tt-between"><strong>Ghi chú của điểm dừng</strong>' +
            (__stopsCtx.canEdit ? '<div class="tt-row">' +
              '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-toggle-done-btn">' + (stop.status === 'done' ? '✓ Đã đi' : 'Đánh dấu đã đi') + '</button>' +
              '<button type="button" class="tt-btn tt-btn-primary tt-btn-sm" id="tt-open-edit-btn">Sửa ghi chú</button>' +
            '</div>' : '') +
            '</div>' +
            items.join('') +
          '</div>';
      }

      var libPlaceHtml = '';
      if (stop.placeId && (stop.placeDescription || stop.placeNote || stop.placePriceRange || stop.placeBestTime)) {
        libPlaceHtml =
          '<div class="tt-note-card">' +
            '<div class="tt-between"><strong>Thông tin từ thư viện địa điểm</strong>' +
            '<a class="tt-btn tt-btn-outline tt-btn-sm" href="/library/' + ttEsc(stop.placeId) + '">Mở trang thư viện →</a></div>' +
            (stop.placeDescription ? '<div class="tt-note-item"><div class="tt-note-label">Mô tả</div><div style="font-size:0.88rem;">' + ttEsc(stop.placeDescription) + '</div></div>' : '') +
            (stop.placeNote ? '<div class="tt-note-item"><div class="tt-note-label">Lưu ý cần biết</div><div style="font-size:0.88rem;">' + ttEsc(stop.placeNote) + '</div></div>' : '') +
            ((stop.placePriceRange || stop.placeBestTime) ? '<div class="tt-row" style="font-size:0.84rem;">' +
              (stop.placePriceRange ? '<span class="tt-badge">Giá tham khảo: ' + ttEsc(stop.placePriceRange) + '</span>' : '') +
              (stop.placeBestTime ? '<span class="tt-badge">Giờ đẹp: ' + ttEsc(stop.placeBestTime) + '</span>' : '') +
            '</div>' : '') +
          '</div>';
      }

      bodyHtml =
        heroHtml +
        '<div>' +
          '<div class="tt-row" style="margin-bottom:8px;">' +
            '<span class="tt-day-label-pill" style="background:' + ttEsc(stop.dayColor || '#0369a1') + ';">' + ttEsc(stop.dayLabel) + ' • Điểm #' + stop.order + '</span>' +
            (stop.categoryLabel ? '<span class="tt-badge tt-badge-primary">' + ttEsc(stop.categoryLabel) + '</span>' : '') +
            (stop.placeArea ? '<span class="tt-badge">' + ttEsc(stop.placeArea) + '</span>' : '') +
            '<span class="tt-badge">' + ttEsc(stop.startTime) + (stop.durationText ? ' • ' + ttEsc(stop.durationText) : '') + '</span>' +
            (!__stopsCtx.hideCosts ? '<span class="tt-badge">' + ttEsc(stop.costFormatted) + '</span>' : '') +
          '</div>' +
          '<h2 class="tt-h2" style="margin:0;">' + ttEsc(stop.name) + '</h2>' +
        '</div>' +
        '<div class="tt-row">' +
          '<a class="tt-btn tt-btn-outline tt-btn-sm" href="' + ttEsc(mapsHref) + '" target="_blank" rel="noopener noreferrer">Google Maps ↗</a>' +
          '<a class="tt-btn tt-btn-outline tt-btn-sm" href="' + ttEsc(tiktokHref) + '" target="_blank" rel="noopener noreferrer">TikTok Review ↗</a>' +
          '<a class="tt-btn tt-btn-outline tt-btn-sm" href="' + ttEsc(ytHref) + '" target="_blank" rel="noopener noreferrer">YouTube Review ↗</a>' +
          (stop.placeId ? '<a class="tt-btn tt-btn-outline tt-btn-sm" href="/library/' + ttEsc(stop.placeId) + '">Trang địa điểm →</a>' : '') +
        '</div>' +
        legHtml +
        notesHtml +
        libPlaceHtml;
    }

    root.innerHTML =
      '<div class="tt-modal-dialog" role="dialog" aria-modal="true" aria-label="' + ttEsc(stop.name) + '">' +
        '<div class="tt-modal-head">' +
          '<div class="tt-row">' +
            '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-modal-prev"' + (idx <= 0 ? ' disabled' : '') + '>← Trước</button>' +
            '<span style="font-size:0.84rem;font-weight:700;color:var(--text-muted);">' + (idx + 1) + ' / ' + total + '</span>' +
            '<button type="button" class="tt-btn tt-btn-outline tt-btn-sm" id="tt-modal-next"' + (idx >= total - 1 ? ' disabled' : '') + '>Sau →</button>' +
          '</div>' +
          '<button type="button" class="tt-icon-btn" id="tt-modal-close" aria-label="Đóng">✕</button>' +
        '</div>' +
        (stop.placeId ? '<div class="tt-modal-tabs">' +
          '<button type="button" class="tt-modal-tab ' + (__modalState.tab === 'notes' ? 'active' : '') + '" data-mtab="notes">Điểm dừng &amp; Ghi chú</button>' +
          '<button type="button" class="tt-modal-tab ' + (__modalState.tab === 'place' ? 'active' : '') + '" data-mtab="place">Bài viết &amp; Thông tin địa điểm</button>' +
        '</div>' : '') +
        '<div class="tt-modal-body">' + bodyHtml + '</div>' +
      '</div>';

    root.classList.add('is-open');
    root.setAttribute('aria-hidden', 'false');

    var closeBtn = document.getElementById('tt-modal-close');
    if (closeBtn) closeBtn.onclick = window.ttCloseStopModal;
    var prevBtn = document.getElementById('tt-modal-prev');
    if (prevBtn && idx > 0) prevBtn.onclick = function () { window.ttOpenStopModal(__stopsCtx.stops[idx - 1].id); };
    var nextBtn = document.getElementById('tt-modal-next');
    if (nextBtn && idx < total - 1) nextBtn.onclick = function () { window.ttOpenStopModal(__stopsCtx.stops[idx + 1].id); };

    root.querySelectorAll('[data-mtab]').forEach(function (tbtn) {
      tbtn.onclick = function () {
        __modalState.tab = tbtn.getAttribute('data-mtab') || 'notes';
        renderModal();
      };
    });

    var editBtn = document.getElementById('tt-open-edit-btn');
    if (editBtn) editBtn.onclick = function () { __modalState.editing = true; renderModal(); };
    var cancelBtn = document.getElementById('tt-cancel-edit-btn');
    if (cancelBtn) cancelBtn.onclick = function () { __modalState.editing = false; renderModal(); };

    var doneBtn = document.getElementById('tt-toggle-done-btn');
    if (doneBtn) {
      doneBtn.onclick = async function () {
        var nextStatus = stop.status === 'done' ? 'todo' : 'done';
        doneBtn.disabled = true;
        try {
          var res = await ttApi('/api/trips/' + encodeURIComponent(__stopsCtx.tripId) + '/stops/' + encodeURIComponent(stop.id), {
            method: 'PATCH',
            body: { version: stop.version, status: nextStatus }
          });
          stop.status = nextStatus;
          if (res && res.stop && res.stop.version) stop.version = res.stop.version;
          syncDomCardFromStop(stop);
          ttToast(nextStatus === 'done' ? 'Đã đánh dấu hoàn thành!' : 'Đã chuyển về dự kiến.');
          renderModal();
        } catch (err) {
          ttToast(err.message, true);
          doneBtn.disabled = false;
        }
      };
    }

    var starPicker = document.getElementById('tt-star-picker');
    if (starPicker) {
      starPicker.querySelectorAll('[data-star]').forEach(function (sb) {
        sb.onclick = function () {
          var val = parseInt(sb.getAttribute('data-star') || '0', 10) || 0;
          starPicker.setAttribute('data-rating', String(val));
          starPicker.querySelectorAll('.tt-star-btn').forEach(function (b) {
            var n = parseInt(b.getAttribute('data-star') || '0', 10) || 0;
            b.classList.toggle('is-on', n <= val);
          });
        };
      });
    }

    var form = document.getElementById('tt-stop-notes-form');
    if (form) {
      form.onsubmit = async function (ev) {
        ev.preventDefault();
        var saveBtn = document.getElementById('tt-save-notes-btn');
        if (saveBtn) saveBtn.disabled = true;
        var ratingVal = parseInt((document.getElementById('tt-star-picker') || {}).getAttribute('data-rating') || '0', 10) || 0;
        var payload = {
          version: stop.version,
          note: (document.getElementById('tt-f-note').value || '').trim() || null,
          photoTips: (document.getElementById('tt-f-photo').value || '').trim() || null,
          trendIdea: (document.getElementById('tt-f-trend').value || '').trim() || null,
          referenceUrl: (document.getElementById('tt-f-ref').value || '').trim() || null,
          personalReview: (document.getElementById('tt-f-review').value || '').trim() || null,
          personalRating: ratingVal > 0 ? ratingVal : null
        };
        try {
          var res = await ttApi('/api/trips/' + encodeURIComponent(__stopsCtx.tripId) + '/stops/' + encodeURIComponent(stop.id), {
            method: 'PATCH',
            body: payload
          });
          stop.note = payload.note || '';
          stop.photoTips = payload.photoTips || '';
          stop.trendIdea = payload.trendIdea || '';
          stop.referenceUrl = payload.referenceUrl || '';
          stop.personalReview = payload.personalReview || '';
          stop.personalRating = payload.personalRating || 0;
          if (res && res.stop && res.stop.version) stop.version = res.stop.version;
          syncDomCardFromStop(stop);
          __modalState.editing = false;
          ttToast('Đã lưu ghi chú điểm dừng!');
          renderModal();
        } catch (err) {
          ttToast(err.message, true);
          if (saveBtn) saveBtn.disabled = false;
        }
      };
    }
  }

  window.ttOpenStopModal = function (stopId) {
    if (__stopsCtx.stops.length === 0) loadStopsCtx();
    var wasOpen = __modalState.open;
    __modalState.closing = false;
    __modalState.open = true;
    __modalState.stopId = stopId;
    __modalState.tab = 'notes';
    __modalState.editing = false;
    window.ttFocusMapStop(stopId);
    renderModal();
    if (!wasOpen && window.ttMotion) {
      window.ttMotion.animateModalOpen(document.getElementById('tt-stop-modal'));
    }
  };

  window.ttCloseStopModal = function () {
    if (!__modalState.open || __modalState.closing) return;
    __modalState.closing = true;
    var root = document.getElementById('tt-stop-modal');
    var finish = function () {
      __modalState.open = false;
      __modalState.editing = false;
      __modalState.closing = false;
      renderModal();
    };
    if (window.ttMotion) {
      window.ttMotion.animateModalClose(root, finish);
    } else {
      finish();
    }
  };

  document.addEventListener('click', function (e) {
    var root = document.getElementById('tt-stop-modal');
    if (root && e.target === root) window.ttCloseStopModal();
  });

  document.addEventListener('keydown', function (e) {
    if (!__modalState.open) return;
    var tag = (e.target && e.target.tagName) || '';
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
    var idx = __stopsCtx.stops.findIndex(function (s) { return s.id === __modalState.stopId; });
    if (e.key === 'Escape') {
      e.preventDefault();
      window.ttCloseStopModal();
    } else if (e.key === 'ArrowLeft' && idx > 0) {
      e.preventDefault();
      window.ttOpenStopModal(__stopsCtx.stops[idx - 1].id);
    } else if (e.key === 'ArrowRight' && idx >= 0 && idx < __stopsCtx.stops.length - 1) {
      e.preventDefault();
      window.ttOpenStopModal(__stopsCtx.stops[idx + 1].id);
    } else if (e.key && e.key.toLowerCase() === 'f' && idx >= 0 && __stopsCtx.stops[idx].placeId) {
      e.preventDefault();
      __modalState.tab = __modalState.tab === 'notes' ? 'place' : 'notes';
      renderModal();
    }
  });

  window.ttToggleStopDoneQuick = async function (stopId, btn) {
    if (__stopsCtx.stops.length === 0) loadStopsCtx();
    if (!__stopsCtx.canEdit) return;
    var stop = __stopsCtx.stops.find(function (s) { return s.id === stopId; });
    if (!stop) return;
    var nextStatus = stop.status === 'done' ? 'todo' : 'done';
    if (btn) btn.disabled = true;
    try {
      var res = await ttApi('/api/trips/' + encodeURIComponent(__stopsCtx.tripId) + '/stops/' + encodeURIComponent(stop.id), {
        method: 'PATCH',
        body: { version: stop.version, status: nextStatus }
      });
      stop.status = nextStatus;
      if (res && res.stop && res.stop.version) stop.version = res.stop.version;
      syncDomCardFromStop(stop);
      ttToast(nextStatus === 'done' ? 'Đã đánh dấu đã đi!' : 'Đã chuyển về dự kiến.');
    } catch (err) {
      ttToast(err.message, true);
    } finally {
      if (btn) btn.disabled = false;
    }
  };

  function csvCell(val) {
    var s = String(val == null ? '' : val);
    var first = s.charAt(0);
    if (first === '=' || first === '+' || first === '@' || first === '\t' || first === '\r' || (first === '-' && !/^-\d+(\.\d+)?$/.test(s))) {
      s = "'" + s;
    }
    if (/[",\r\n]/.test(s)) {
      return '"' + s.replace(/"/g, '""') + '"';
    }
    return s;
  }

  window.ttExportTripCsv = function () {
    if (__stopsCtx.stops.length === 0) loadStopsCtx();
    var activeDay = window.__ttActiveDayFilter || 'all';
    var list = activeDay === 'all'
      ? __stopsCtx.stops
      : __stopsCtx.stops.filter(function (s) { return String(s.dayIndex) === String(activeDay); });
    if (!list.length) {
      ttToast('Không có điểm dừng nào để xuất CSV.', true);
      return;
    }
    var hideCosts = !!__stopsCtx.hideCosts;
    var headers = ['Ngày', 'STT', 'Giờ bắt đầu', 'Thời lượng', 'Điểm dừng', 'Loại hình', 'Khu vực', 'Di chuyển'];
    if (!hideCosts) headers.push('Chi phí (VND)');
    headers.push('Trạng thái', 'Ghi chú', 'Mẹo chụp ảnh', 'Ý tưởng trend', 'Đánh giá', 'Google Maps');

    var totalCost = 0;
    var lines = [headers.map(csvCell).join(',')];
    list.forEach(function (s) {
      if (!hideCosts) totalCost += Number(s.cost || 0);
      var stLabel = s.status === 'done' ? 'Đã đi' : (s.status === 'skipped' ? 'Bỏ qua' : 'Dự kiến');
      var row = [
        s.dayLabel || '',
        s.order || '',
        s.startTime || '',
        s.durationText || '',
        s.name || '',
        s.categoryLabel || '',
        s.placeArea || '',
        s.transportLabel || s.transportMode || ''
      ];
      if (!hideCosts) row.push(s.cost || 0);
      row.push(
        stLabel,
        s.note || '',
        s.photoTips || '',
        s.trendIdea || '',
        s.personalRating > 0 ? (s.personalRating + '/5') : '',
        s.googleMapsUrl || s.mapUrl || ''
      );
      lines.push(row.map(csvCell).join(','));
    });

    var totalRow = ['Tổng cộng', list.length + ' điểm', '', '', '', '', '', ''];
    if (!hideCosts) totalRow.push(totalCost);
    totalRow.push('', '', '', '', '', '');
    lines.push(totalRow.map(csvCell).join(','));

    var ws = document.getElementById('tt-trip-workspace');
    var rawName = (ws && ws.getAttribute('data-trip-name')) || 'lich-trinh';
    var slug = rawName
      .normalize('NFD')
      .replace(/[\u0300-\u036f]/g, '')
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '') || 'lich-trinh';
    var suffix = activeDay === 'all' ? '' : ('-ngay-' + (parseInt(activeDay, 10) + 1));
    var filename = 'trip-tracker-' + slug + suffix + '.csv';

    var blob = new Blob(['\uFEFF' + lines.join('\r\n')], { type: 'text/csv;charset=utf-8;' });
    var url = URL.createObjectURL(blob);
    var a = document.createElement('a');
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    setTimeout(function () { URL.revokeObjectURL(url); }, 1000);
    ttToast('Đã xuất ' + list.length + ' điểm dừng ra file CSV');
  };

  window.ttPrintTripSheet = function () {
    window.ttSetTripViewMode('sheet', { skipSave: true, skipUrl: true });
    setTimeout(function () { window.print(); }, 60);
  };

  window.ttSyncStopsFromServer = function (updatedStops) {
    if (!Array.isArray(updatedStops) || !updatedStops.length) return;
    if (__stopsCtx.stops.length === 0) loadStopsCtx();
    var byId = {};
    updatedStops.forEach(function (s) {
      if (s && s.id) byId[s.id] = s;
    });
    __stopsCtx.stops = __stopsCtx.stops.map(function (existing) {
      var next = byId[existing.id];
      if (!next) return existing;
      return Object.assign({}, existing, {
        position: typeof next.position === 'number' ? next.position : existing.position,
        startTime: next.startTime || existing.startTime,
        durationMin: typeof next.durationMin === 'number' ? next.durationMin : existing.durationMin,
        version: typeof next.version === 'number' ? next.version : existing.version
      });
    });
  };

  window.ttBuildChunkedGoogleMapsUrls = function (stops, travelMode) {
    var mode = travelMode === 'walking' ? 'walking' : 'driving';
    var points = (Array.isArray(stops) ? stops : []).map(function (s) {
      var label = (s && s.name) ? String(s.name).trim() : 'Điểm dừng';
      var query = '';
      if (s && typeof s.lat === 'number' && typeof s.lng === 'number' && isFinite(s.lat) && isFinite(s.lng)) {
        query = s.lat.toFixed(5) + ',' + s.lng.toFixed(5);
      } else if (s && s.placeArea) {
        query = (label + ' ' + s.placeArea).trim();
      } else {
        query = label;
      }
      return { label: label, query: query };
    }).filter(function (p) { return p.query.length > 0; });

    if (points.length < 2) return [];

    var legs = [];
    var start = 0;
    var legIndex = 1;
    while (start + 1 < points.length) {
      var end = Math.min(start + 10, points.length - 1);
      var origin = points[start];
      var dest = points[end];
      var waypoints = points.slice(start + 1, end);
      var params = new URLSearchParams();
      params.set('api', '1');
      params.set('origin', origin.query);
      params.set('destination', dest.query);
      if (waypoints.length > 0) {
        params.set('waypoints', waypoints.map(function (w) { return w.query; }).join('|'));
      }
      params.set('travelmode', mode);
      legs.push({
        legIndex: legIndex,
        fromLabel: origin.label,
        toLabel: dest.label,
        stopCount: end - start + 1,
        url: 'https://www.google.com/maps/dir/?' + params.toString()
      });
      legIndex += 1;
      start = end;
    }
    return legs;
  };

  window.ttOpenDayMapsRoute = function (dayIndex) {
    if (__stopsCtx.stops.length === 0) loadStopsCtx();
    var dayStops = __stopsCtx.stops.filter(function (s) {
      return String(s.dayIndex) === String(dayIndex);
    });
    var legs = window.ttBuildChunkedGoogleMapsUrls(dayStops, 'driving');
    if (!legs.length) {
      ttToast('Cần ít nhất 2 điểm dừng có vị trí để mở lộ trình Google Maps.', true);
      return;
    }
    window.open(legs[0].url, '_blank', 'noopener,noreferrer');
    if (legs.length > 1) {
      ttToast('Ngày có nhiều điểm nên đã chia thành ' + legs.length + ' chặng Google Maps (đang mở chặng 1).');
    }
  };

  window.ttExportTripIcs = async function () {
    if (__stopsCtx.stops.length === 0) loadStopsCtx();
    var tripId = __stopsCtx.tripId;
    if (!tripId) {
      var shareEl = document.getElementById('tt-share-modal');
      tripId = shareEl ? (shareEl.getAttribute('data-trip-id') || '') : '';
    }
    if (!tripId) {
      ttToast('Không xác định được chuyến đi để xuất lịch .ics.', true);
      return;
    }
    var url = '/api/trips/' + encodeURIComponent(tripId) + '/export.ics';
    try {
      var sp = new URLSearchParams(window.location.search);
      var token = sp.get('shareToken');
      if (token) url += '?shareToken=' + encodeURIComponent(token);
    } catch (_) {}

    try {
      var res = await fetch(url, { credentials: 'same-origin' });
      if (!res.ok) {
        var msg = 'Không thể xuất lịch .ics.';
        try {
          var errJson = await res.json();
          if (errJson && errJson.error && errJson.error.message) msg = errJson.error.message;
        } catch (_) {}
        ttToast(msg, true);
        return;
      }
      var blob = await res.blob();
      var objUrl = URL.createObjectURL(blob);
      var a = document.createElement('a');
      a.href = objUrl;
      a.download = 'trip-' + tripId + '.ics';
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      setTimeout(function () { URL.revokeObjectURL(objUrl); }, 1000);
      ttToast('Đã tải xuống file lịch .ics');
    } catch (_) {
      ttToast('Lỗi kết nối khi xuất lịch .ics.', true);
    }
  };

  document.addEventListener('DOMContentLoaded', loadStopsCtx);
})();


if (window.TT) {
  window.TT.modal = {
    openStop: window.ttOpenStopModal,
    closeStop: window.ttCloseStopModal
  };
}
