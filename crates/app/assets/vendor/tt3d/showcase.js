/* Trip-Tracker WebGL 3D Showcase Controller (vanilla ES2018 IIFE) */
(function () {
  'use strict';

  var FALLBACK_IMAGES = [
    '/seed-images/sys-place-bd-bai-bien-quy-nhon.webp',
    '/seed-images/sys-place-bd-bai-xep.webp',
    '/seed-images/sys-place-bd-banh-hoi-chao-long.webp',
    '/seed-images/sys-place-bd-banh-xeo-tom-nhay.webp',
    '/seed-images/sys-place-bd-bao-tang-quang-trung.webp',
    '/seed-images/sys-place-bd-bun-ca-phuong-teo.webp',
  ];

  var ACCENT_PALETTE = [
    [255, 171, 200],
    [28, 87, 48],
    [203, 156, 248],
    [248, 216, 103],
    [88, 184, 168],
  ];

  var CATEGORY_ACCENT_RGB = {
    'check-in': [255, 171, 200],
    'an-uong': [232, 55, 41],
    'cafe': [248, 216, 103],
    'luu-tru': [93, 157, 197],
    'hoat-dong': [28, 87, 48],
    'binh-minh-hoang-hon': [203, 156, 248],
    'di-chuyen': [88, 184, 168],
  };

  function escHtml(str) {
    if (typeof window.ttEsc === 'function') return window.ttEsc(str);
    return String(str == null ? '' : str)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function clamp(v, lo, hi) {
    return v < lo ? lo : v > hi ? hi : v;
  }

  function lerp(a, b, t) {
    return a + (b - a) * t;
  }

  function pad2(n) {
    return n < 10 ? '0' + n : String(n);
  }

  function prefersReducedMotion() {
    return (
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches
    );
  }

  function isStopModalOpen() {
    var modal = document.getElementById('tt-stop-modal');
    return Boolean(modal && modal.classList.contains('is-open'));
  }

  function buildEntries(stops) {
    var sorted = (Array.isArray(stops) ? stops.slice() : []).sort(function (a, b) {
      var da = typeof a.dayIndex === 'number' ? a.dayIndex : 0;
      var db = typeof b.dayIndex === 'number' ? b.dayIndex : 0;
      if (da !== db) return da - db;
      var oa = typeof a.order === 'number' ? a.order : 0;
      var ob = typeof b.order === 'number' ? b.order : 0;
      if (oa !== ob) return oa - ob;
      return String(a.startTime || '').localeCompare(String(b.startTime || ''));
    });

    var entries = [];
    var prevSrc = null;

    for (var i = 0; i < sorted.length; i += 1) {
      var s = sorted[i];
      if (!s || !s.id) continue;
      var dayIndex = typeof s.dayIndex === 'number' ? s.dayIndex : 0;
      var dayLabel = s.dayLabel || 'Ngày ' + (dayIndex + 1);
      var title = s.name || 'Điểm dừng chân';
      var area = s.placeArea || 'Hành trình tự do';
      var catLabel = s.categoryLabel || 'Hoạt động';
      var startTime = s.startTime || '08:00';

      var cycleSrc = FALLBACK_IMAGES[i % FALLBACK_IMAGES.length];
      var imageSrc = s.heroUrl || s.thumbUrl || cycleSrc;
      var fallbackSrc = s.thumbUrl || cycleSrc;

      if (imageSrc === prevSrc) {
        for (var off = 1; off <= FALLBACK_IMAGES.length; off += 1) {
          var cand = FALLBACK_IMAGES[(i + off) % FALLBACK_IMAGES.length];
          if (cand !== prevSrc) {
            imageSrc = cand;
            fallbackSrc = cand;
            break;
          }
        }
      }
      prevSrc = imageSrc;

      var accentRgb =
        CATEGORY_ACCENT_RGB[s.category] ||
        ACCENT_PALETTE[i % ACCENT_PALETTE.length];

      entries.push({
        id: String(s.id),
        dayIndex: dayIndex,
        dayLabel: dayLabel,
        title: title,
        subtitle: area + ' – ' + catLabel,
        badgeText: dayLabel + ' – ' + startTime,
        imageSrc: imageSrc,
        fallbackSrc: fallbackSrc,
        accentRgb: accentRgb,
      });
    }

    return entries;
  }

  function buildDayJumpPills(entries) {
    var seen = {};
    var pills = [];
    for (var i = 0; i < entries.length; i += 1) {
      var e = entries[i];
      if (seen[e.dayIndex] === undefined) {
        seen[e.dayIndex] = true;
        pills.push({
          dayIndex: e.dayIndex,
          label: 'N' + (e.dayIndex + 1),
          firstEntryIndex: i,
        });
      }
    }
    return pills;
  }

  var activeState = null;

  function closeShowcase() {
    if (!activeState) return;
    var st = activeState;
    activeState = null;

    if (st.ribbonRaf) window.cancelAnimationFrame(st.ribbonRaf);
    if (st.cloudRaf) window.cancelAnimationFrame(st.cloudRaf);
    if (st.resizeObserver) st.resizeObserver.disconnect();
    if (st.modalObserver) st.modalObserver.disconnect();

    window.removeEventListener('wheel', st.onWheel);
    window.removeEventListener('keydown', st.onKeyDown);
    window.removeEventListener('resize', st.onResize);

    if (st.renderer) {
      try {
        st.renderer.dispose();
      } catch (_) {}
    }

    if (st.overlay && st.overlay.parentNode) {
      st.overlay.parentNode.removeChild(st.overlay);
    }

    document.documentElement.style.overflow = st.prevOverflow || '';

    if (st.triggerEl && typeof st.triggerEl.focus === 'function') {
      try {
        st.triggerEl.focus();
      } catch (_) {}
    }
  }

  function openShowcase(opts) {
    if (activeState) {
      closeShowcase();
    }

    var tripName = (opts && opts.tripName) || 'Hành trình';
    var entries = buildEntries((opts && opts.stops) || []);
    var dayPills = buildDayJumpPills(entries);
    var triggerEl = (opts && opts.triggerEl) || document.activeElement;

    var prevOverflow = document.documentElement.style.overflow;
    document.documentElement.style.overflow = 'hidden';

    var overlay = document.createElement('div');
    overlay.id = 'tt-3d-overlay';
    overlay.setAttribute('role', 'dialog');
    overlay.setAttribute('aria-modal', 'true');
    overlay.setAttribute('aria-label', 'Trình chiếu 3D ' + tripName);
    overlay.className = 'tt-3d-overlay';

    // Top-left HUD
    var header = document.createElement('header');
    header.className = 'tt-3d-hud-tl';

    var closeBtn = document.createElement('button');
    closeBtn.type = 'button';
    closeBtn.className = 'tt-3d-pill tt-3d-close-btn';
    closeBtn.textContent = '← Quay lại lịch trình';
    closeBtn.addEventListener('click', closeShowcase);
    header.appendChild(closeBtn);

    var titlePill = document.createElement('span');
    titlePill.className = 'tt-3d-pill tt-3d-trip-name';
    titlePill.textContent = tripName;
    header.appendChild(titlePill);

    var dayButtons = [];
    if (dayPills.length > 1) {
      var dayGroup = document.createElement('div');
      dayGroup.className = 'tt-3d-day-pills';
      dayGroup.setAttribute('role', 'group');
      dayGroup.setAttribute('aria-label', 'Nhảy nhanh theo ngày');
      for (var d = 0; d < dayPills.length; d += 1) {
        (function (pill) {
          var btn = document.createElement('button');
          btn.type = 'button';
          btn.className = 'tt-3d-day-pill';
          btn.textContent = pill.label;
          btn.setAttribute('data-day-index', String(pill.dayIndex));
          btn.addEventListener('click', function () {
            jumpToIndex(pill.firstEntryIndex);
          });
          dayGroup.appendChild(btn);
          dayButtons.push({ dayIndex: pill.dayIndex, el: btn });
        })(dayPills[d]);
      }
      header.appendChild(dayGroup);
    }

    // Bottom-left HUD
    var modeGroup = document.createElement('div');
    modeGroup.className = 'tt-3d-hud-bl';
    modeGroup.setAttribute('role', 'group');
    modeGroup.setAttribute('aria-label', 'Chế độ hiển thị');

    var btnRibbonMode = document.createElement('button');
    btnRibbonMode.type = 'button';
    btnRibbonMode.className = 'tt-3d-mode-btn is-active';
    btnRibbonMode.textContent = 'NỔI BẬT';
    btnRibbonMode.setAttribute('aria-pressed', 'true');

    var modeSep = document.createElement('span');
    modeSep.className = 'tt-3d-mode-sep';
    modeSep.setAttribute('aria-hidden', 'true');
    modeSep.textContent = '/';

    var btnIndexMode = document.createElement('button');
    btnIndexMode.type = 'button';
    btnIndexMode.className = 'tt-3d-mode-btn';
    btnIndexMode.textContent = 'ĐẦY ĐỦ';
    btnIndexMode.setAttribute('aria-pressed', 'false');

    modeGroup.appendChild(btnRibbonMode);
    modeGroup.appendChild(modeSep);
    modeGroup.appendChild(btnIndexMode);

    // Bottom-right HUD
    var counterWrap = document.createElement('div');
    counterWrap.className = 'tt-3d-hud-br';
    var counterBtn = document.createElement('button');
    counterBtn.type = 'button';
    counterBtn.className = 'tt-3d-counter-btn';
    if (entries.length === 0) {
      counterBtn.style.display = 'none';
    }
    counterWrap.appendChild(counterBtn);

    // Stage containers
    var ribbonStage = document.createElement('div');
    ribbonStage.className = 'tt-3d-ribbon-stage';

    var cloudStage = document.createElement('div');
    cloudStage.className = 'tt-3d-cloud-stage';
    cloudStage.style.display = 'none';

    overlay.appendChild(ribbonStage);
    overlay.appendChild(cloudStage);
    overlay.appendChild(header);
    overlay.appendChild(modeGroup);
    overlay.appendChild(counterWrap);
    document.body.appendChild(overlay);

    var state = {
      overlay: overlay,
      triggerEl: triggerEl,
      prevOverflow: prevOverflow,
      mode: 'ribbon',
      activeIndex: 0,
      renderer: null,
      ribbonRaf: 0,
      cloudRaf: 0,
      resizeObserver: null,
      modalObserver: null,
      onWheel: function () {},
      onKeyDown: function () {},
      onResize: function () {},
    };
    activeState = state;

    function updateCounterAndDayPills(idx) {
      state.activeIndex = idx;
      var entry = entries[idx];
      if (entry) {
        counterBtn.textContent =
          pad2(idx + 1) + '/' + pad2(entries.length) + ' – ' + entry.title;
        for (var i = 0; i < dayButtons.length; i += 1) {
          dayButtons[i].el.classList.toggle(
            'is-active',
            dayButtons[i].dayIndex === entry.dayIndex
          );
        }
      }
    }

    counterBtn.addEventListener('click', function () {
      var entry = entries[state.activeIndex];
      if (entry && typeof window.ttOpenStopModal === 'function') {
        window.ttOpenStopModal(entry.id);
      }
    });

    function openEntryDetail(entry) {
      if (entry && typeof window.ttOpenStopModal === 'function') {
        window.ttOpenStopModal(entry.id);
      }
    }

    // Ribbon state
    var currentWorldX = 0;
    var targetWorldX = 0;
    var hoveredSlotId = null;
    var mouseQx = 0;
    var mouseQy = 0;
    var drag = {
      active: false,
      pointerId: null,
      startX: 0,
      lastX: 0,
      lastTime: 0,
      dragDistance: 0,
      releaseVelocityPxPerMs: 0,
    };
    var startTime = performance.now();
    var lastReportedIndex = -1;
    var fallbackMode = prefersReducedMotion();

    function scheduleRibbonFrame() {
      if (
        !activeState ||
        state.mode !== 'ribbon' ||
        fallbackMode ||
        isStopModalOpen() ||
        state.ribbonRaf !== 0
      ) {
        return;
      }
      state.ribbonRaf = window.requestAnimationFrame(ribbonTick);
    }

    function ribbonTick(now) {
      state.ribbonRaf = 0;
      if (!activeState || state.mode !== 'ribbon' || isStopModalOpen()) {
        return;
      }
      var renderer = state.renderer;
      if (!renderer) return;

      var strideWorld = Math.max(renderer.getStrideWorld(), 1);
      var diff = targetWorldX - currentWorldX;
      var settled = Math.abs(diff) < 0.0005;
      var nextX = settled ? targetWorldX : currentWorldX + diff * 0.095;
      var velocity = settled ? 0 : (targetWorldX - nextX) / strideWorld;
      currentWorldX = nextX;

      var res = renderer.renderFrame({
        scrollWorldX: nextX,
        velocity: velocity,
        hoveredSlotId: hoveredSlotId,
        mouseQx: mouseQx,
        mouseQy: mouseQy,
        timeSec: (now - startTime) * 0.001,
      });

      if (entries.length > 0 && res.centerCardIndex !== lastReportedIndex) {
        lastReportedIndex = res.centerCardIndex;
        updateCounterAndDayPills(res.centerCardIndex);
      }

      var shouldContinue =
        !isStopModalOpen() &&
        (Math.abs(targetWorldX - currentWorldX) >= 0.0005 ||
          res.hasActiveHover ||
          drag.active);

      if (shouldContinue) {
        state.ribbonRaf = window.requestAnimationFrame(ribbonTick);
      }
    }

    function jumpToIndex(targetIdx) {
      if (entries.length === 0) return;
      if (state.mode !== 'ribbon') {
        setMode('ribbon');
      }
      if (fallbackMode || !state.renderer) {
        updateCounterAndDayPills(targetIdx);
        var cardEl = ribbonStage.querySelector(
          '[data-entry-index="' + targetIdx + '"]'
        );
        if (cardEl && typeof cardEl.scrollIntoView === 'function') {
          cardEl.scrollIntoView({ behavior: 'smooth', inline: 'center' });
        }
        return;
      }
      var renderer = state.renderer;
      var strideWorld = Math.max(renderer.getStrideWorld(), 0.001);
      var trackLoop = strideWorld * entries.length;
      var wrapFn =
        window.TTRibbonEngine && window.TTRibbonEngine.wrapCoord
          ? window.TTRibbonEngine.wrapCoord
          : function (v, lo, hi) {
              var span = hi - lo;
              return ((((v - lo) % span) + span) % span) + lo;
            };
      var targetMod = wrapFn(targetIdx * strideWorld, 0, trackLoop);
      var currentMod = wrapFn(currentWorldX, 0, trackLoop);
      var delta = targetMod - currentMod;
      if (delta > trackLoop * 0.5) delta -= trackLoop;
      if (delta < -trackLoop * 0.5) delta += trackLoop;
      targetWorldX = currentWorldX + delta;
      updateCounterAndDayPills(targetIdx);
      scheduleRibbonFrame();
    }

    function renderFallbackRibbon() {
      ribbonStage.innerHTML = '';
      ribbonStage.className = 'tt-3d-ribbon-stage is-fallback';
      if (entries.length === 0) {
        var emptyP = document.createElement('p');
        emptyP.className = 'tt-3d-empty-msg';
        emptyP.textContent = 'Chuyến đi này chưa có điểm dừng nào.';
        ribbonStage.appendChild(emptyP);
        return;
      }
      var scroller = document.createElement('div');
      scroller.className = 'tt-3d-fallback-list';
      for (var i = 0; i < entries.length; i += 1) {
        (function (entry, idx) {
          var card = document.createElement('button');
          card.type = 'button';
          card.className = 'tt-3d-fallback-card';
          card.setAttribute('data-entry-index', String(idx));
          card.innerHTML =
            '<img src="' +
            escHtml(entry.fallbackSrc || entry.imageSrc) +
            '" alt="' +
            escHtml(entry.title) +
            '" loading="lazy" decoding="async">' +
            '<div class="tt-3d-fallback-cap">' +
            '<span class="tt-3d-fallback-badge">' +
            escHtml(entry.badgeText) +
            '</span>' +
            '<p class="tt-3d-fallback-title">' +
            escHtml(entry.title) +
            '</p>' +
            '<p class="tt-3d-fallback-sub">' +
            escHtml(entry.subtitle) +
            '</p>' +
            '</div>';
          card.addEventListener('click', function () {
            updateCounterAndDayPills(idx);
            openEntryDetail(entry);
          });
          scroller.appendChild(card);
        })(entries[i], i);
      }
      ribbonStage.appendChild(scroller);
    }

    if (!fallbackMode && window.TTRibbonEngine && window.TTRibbonEngine.createWebglRibbonRenderer) {
      var canvas = document.createElement('canvas');
      canvas.className = 'tt-3d-canvas';
      ribbonStage.appendChild(canvas);

      var renderer = window.TTRibbonEngine.createWebglRibbonRenderer(canvas, {
        onTextureUpdated: scheduleRibbonFrame,
      });

      if (!renderer) {
        fallbackMode = true;
        renderFallbackRibbon();
      } else {
        state.renderer = renderer;
        renderer.setCards(
          entries.map(function (e) {
            return {
              id: e.id,
              title: e.title,
              subtitle: e.subtitle,
              badgeText: e.badgeText,
              imageSrc: e.imageSrc,
              fallbackSrc: e.fallbackSrc,
              accentRgb: e.accentRgb,
            };
          })
        );

        if (entries.length === 0) {
          var emptyWrap = document.createElement('div');
          emptyWrap.className = 'tt-3d-empty-wrap';
          var emptyTxt = document.createElement('p');
          emptyTxt.className = 'tt-3d-empty-msg';
          emptyTxt.textContent = 'Chuyến đi này chưa có điểm dừng nào.';
          emptyWrap.appendChild(emptyTxt);
          ribbonStage.appendChild(emptyWrap);
        }

        ribbonStage.style.cursor = 'grab';

        ribbonStage.addEventListener('pointerdown', function (e) {
          if (state.mode !== 'ribbon' || isStopModalOpen() || e.button !== 0) return;
          if (ribbonStage.setPointerCapture) {
            try {
              ribbonStage.setPointerCapture(e.pointerId);
            } catch (_) {}
          }
          drag = {
            active: true,
            pointerId: e.pointerId,
            startX: e.clientX,
            lastX: e.clientX,
            lastTime: performance.now(),
            dragDistance: 0,
            releaseVelocityPxPerMs: 0,
          };
          scheduleRibbonFrame();
        });

        ribbonStage.addEventListener('pointermove', function (e) {
          if (state.mode !== 'ribbon' || isStopModalOpen() || !state.renderer) return;
          if (drag.active && drag.pointerId === e.pointerId) {
            var dx = e.clientX - drag.lastX;
            var now = performance.now();
            var dt = Math.max(now - drag.lastTime, 1);
            drag.dragDistance += Math.abs(dx);
            drag.releaseVelocityPxPerMs = -dx / dt;
            drag.lastX = e.clientX;
            drag.lastTime = now;
            if (drag.dragDistance >= 8) {
              ribbonStage.style.cursor = 'grabbing';
              var strideWorld = state.renderer.getStrideWorld();
              targetWorldX += -dx * (strideWorld / 460) * 1.5;
            }
            scheduleRibbonFrame();
            return;
          }
          var hit = state.renderer.hitTest(e.clientX, e.clientY);
          if (hit) {
            hoveredSlotId = hit.slotId;
            mouseQx = hit.localQx;
            mouseQy = hit.localQy;
            ribbonStage.style.cursor = 'pointer';
          } else {
            hoveredSlotId = null;
            ribbonStage.style.cursor = 'grab';
          }
          scheduleRibbonFrame();
        });

        function finishDrag(e, cancelled) {
          if (!drag.active || drag.pointerId !== e.pointerId) return;
          if (
            ribbonStage.hasPointerCapture &&
            ribbonStage.hasPointerCapture(e.pointerId)
          ) {
            try {
              ribbonStage.releasePointerCapture(e.pointerId);
            } catch (_) {}
          }
          var elapsed = performance.now() - drag.lastTime;
          var wasDrag = drag.dragDistance >= 8;
          var releaseVel = drag.releaseVelocityPxPerMs;
          drag.active = false;
          drag.pointerId = null;

          if (!state.renderer || cancelled || isStopModalOpen()) {
            ribbonStage.style.cursor = 'grab';
            scheduleRibbonFrame();
            return;
          }
          if (wasDrag) {
            if (elapsed < 100) {
              var sw = state.renderer.getStrideWorld();
              targetWorldX += releaseVel * 12 * (sw / 460);
            }
            ribbonStage.style.cursor = 'grab';
            scheduleRibbonFrame();
            return;
          }
          var hit = state.renderer.hitTest(e.clientX, e.clientY);
          if (hit) {
            var stride = state.renderer.getStrideWorld();
            targetWorldX = hit.slotId * stride;
            var entry = entries[hit.cardIndex];
            if (entry) {
              updateCounterAndDayPills(hit.cardIndex);
              openEntryDetail(entry);
            }
          }
          ribbonStage.style.cursor = 'grab';
          scheduleRibbonFrame();
        }

        ribbonStage.addEventListener('pointerup', function (e) {
          finishDrag(e, false);
        });
        ribbonStage.addEventListener('pointercancel', function (e) {
          finishDrag(e, true);
        });
        ribbonStage.addEventListener('pointerleave', function () {
          hoveredSlotId = null;
          if (!drag.active) ribbonStage.style.cursor = 'grab';
          scheduleRibbonFrame();
        });

        state.onResize = function () {
          if (state.renderer) {
            state.renderer.resize();
            scheduleRibbonFrame();
          }
        };
        window.addEventListener('resize', state.onResize);

        if (typeof ResizeObserver !== 'undefined') {
          state.resizeObserver = new ResizeObserver(function () {
            if (state.renderer) {
              state.renderer.resize();
              scheduleRibbonFrame();
            }
          });
          state.resizeObserver.observe(canvas);
        }

        scheduleRibbonFrame();
      }
    } else {
      fallbackMode = true;
      renderFallbackRibbon();
    }

    // Index cloud (ĐẦY ĐỦ mode)
    var cloudBuilt = false;
    var cloudHoveredId = null;
    var cloudCardEl = null;
    var cloudCardImg = null;
    var cloudCardBadge = null;
    var cloudCardTitle = null;
    var cloudItemButtons = [];
    var cloudPointer = { x: 0, y: 0, active: false };
    var cloudPos = { x: 0, y: 0 };

    function scheduleCloudFrame() {
      if (!activeState || state.mode !== 'index' || state.cloudRaf !== 0) return;
      state.cloudRaf = window.requestAnimationFrame(cloudTick);
    }

    function cloudTick() {
      state.cloudRaf = 0;
      if (!activeState || state.mode !== 'index' || !cloudCardEl) return;
      if (!cloudHoveredId || !cloudPointer.active) {
        cloudCardEl.style.transform =
          'translate3d(' +
          (cloudPos.x - 160).toFixed(1) +
          'px,' +
          (cloudPos.y - 95).toFixed(1) +
          'px,0) perspective(900px) rotateX(0deg) rotateY(0deg) skewX(0deg)';
        return;
      }
      var nx = lerp(cloudPos.x, cloudPointer.x, 0.14);
      var ny = lerp(cloudPos.y, cloudPointer.y, 0.14);
      var vx = nx - cloudPos.x;
      var vy = ny - cloudPos.y;
      cloudPos.x = nx;
      cloudPos.y = ny;

      var dist = Math.hypot(cloudPointer.x - nx, cloudPointer.y - ny);
      var speed = Math.hypot(vx, vy);
      if (dist <= 0.4 && speed <= 0.05) {
        cloudPos.x = cloudPointer.x;
        cloudPos.y = cloudPointer.y;
        cloudCardEl.style.transform =
          'translate3d(' +
          (cloudPos.x - 160).toFixed(1) +
          'px,' +
          (cloudPos.y - 95).toFixed(1) +
          'px,0) perspective(900px) rotateX(0deg) rotateY(0deg) skewX(0deg)';
        return;
      }

      var ry = clamp(vx * 0.75, -14, 14);
      var rx = clamp(-vy * 0.65, -12, 12);
      var sx = clamp(-vx * 0.25, -6, 6);
      cloudCardEl.style.transform =
        'translate3d(' +
        (nx - 160).toFixed(1) +
        'px,' +
        (ny - 95).toFixed(1) +
        'px,0) perspective(900px) rotateX(' +
        rx.toFixed(2) +
        'deg) rotateY(' +
        ry.toFixed(2) +
        'deg) skewX(' +
        sx.toFixed(2) +
        'deg)';

      state.cloudRaf = window.requestAnimationFrame(cloudTick);
    }

    function setCloudHover(entry) {
      cloudHoveredId = entry ? entry.id : null;
      var reduce = prefersReducedMotion();
      var hcx = 0;
      var hcy = 0;
      var hasHoveredRect = false;

      if (entry && !reduce) {
        for (var i = 0; i < cloudItemButtons.length; i += 1) {
          if (cloudItemButtons[i].entry.id === entry.id) {
            var hr = cloudItemButtons[i].btn.getBoundingClientRect();
            hcx = hr.left + hr.width * 0.5;
            hcy = hr.top + hr.height * 0.5;
            hasHoveredRect = true;
            break;
          }
        }
      }

      for (var j = 0; j < cloudItemButtons.length; j += 1) {
        var item = cloudItemButtons[j];
        var isHov = Boolean(entry && item.entry.id === entry.id);
        var isDim = Boolean(entry && !isHov);
        item.btn.classList.toggle('is-hovered', isHov);
        item.btn.classList.toggle('is-dimmed', isDim);

        if (!entry || reduce || !hasHoveredRect || isHov) {
          item.btn.style.transform = 'translate3d(0px, 0px, 0)';
        } else {
          var rect = item.btn.getBoundingClientRect();
          var dx = rect.left + rect.width * 0.5 - hcx;
          var dy = rect.top + rect.height * 0.5 - hcy;
          var dist = Math.hypot(dx, dy);
          if (dist > 1 && dist < 340) {
            var strength = (1 - dist / 340) * 16;
            item.btn.style.transform =
              'translate3d(' +
              ((dx / dist) * strength).toFixed(1) +
              'px, ' +
              ((dy / dist) * strength).toFixed(1) +
              'px, 0)';
          } else {
            item.btn.style.transform = 'translate3d(0px, 0px, 0)';
          }
        }
      }

      if (cloudCardEl) {
        if (!entry || window.innerWidth < 640) {
          cloudCardEl.style.display = 'none';
        } else {
          cloudCardBadge.textContent = entry.badgeText;
          cloudCardTitle.textContent = entry.title;
          cloudCardImg.style.display = 'block';
          cloudCardImg.src = entry.imageSrc;
          cloudCardImg.onerror = function () {
            if (entry.fallbackSrc && cloudCardImg.getAttribute('src') !== entry.fallbackSrc) {
              cloudCardImg.src = entry.fallbackSrc;
            } else {
              cloudCardImg.style.display = 'none';
            }
          };
          cloudCardEl.style.display = 'block';
          scheduleCloudFrame();
        }
      }
    }

    function ensureCloudBuilt() {
      if (cloudBuilt) return;
      cloudBuilt = true;

      if (entries.length === 0) {
        var emptyP = document.createElement('p');
        emptyP.className = 'tt-3d-empty-msg';
        emptyP.textContent = 'Chưa có điểm dừng nào trong chuyến đi này.';
        cloudStage.appendChild(emptyP);
        return;
      }

      cloudCardEl = document.createElement('div');
      cloudCardEl.className = 'tt-3d-cloud-preview';
      cloudCardEl.setAttribute('aria-hidden', 'true');
      cloudCardEl.style.display = 'none';

      cloudCardImg = document.createElement('img');
      cloudCardImg.alt = '';
      cloudCardEl.appendChild(cloudCardImg);

      var cap = document.createElement('div');
      cap.className = 'tt-3d-cloud-preview-cap';
      cloudCardBadge = document.createElement('p');
      cloudCardBadge.className = 'tt-3d-cloud-preview-badge';
      cloudCardTitle = document.createElement('p');
      cloudCardTitle.className = 'tt-3d-cloud-preview-title';
      cap.appendChild(cloudCardBadge);
      cap.appendChild(cloudCardTitle);
      cloudCardEl.appendChild(cap);
      cloudStage.appendChild(cloudCardEl);

      cloudStage.addEventListener('pointermove', function (e) {
        if (!cloudPointer.active) {
          cloudPos.x = e.clientX;
          cloudPos.y = e.clientY;
        }
        cloudPointer.x = e.clientX;
        cloudPointer.y = e.clientY;
        cloudPointer.active = true;
        if (cloudHoveredId) scheduleCloudFrame();
      });
      cloudStage.addEventListener('pointerleave', function () {
        setCloudHover(null);
      });

      var grid = document.createElement('div');
      grid.className = 'tt-3d-cloud-grid';
      for (var i = 0; i < entries.length; i += 1) {
        (function (entry, idx) {
          var wrap = document.createElement('span');
          wrap.className = 'tt-3d-cloud-item';

          var btn = document.createElement('button');
          btn.type = 'button';
          btn.className = 'tt-3d-cloud-btn';
          btn.textContent = entry.title;

          btn.addEventListener('mouseenter', function (e) {
            if (!cloudPointer.active) {
              cloudPos.x = e.clientX;
              cloudPos.y = e.clientY;
            }
            cloudPointer.x = e.clientX;
            cloudPointer.y = e.clientY;
            cloudPointer.active = true;
            setCloudHover(entry);
          });
          btn.addEventListener('mouseleave', function () {
            if (cloudHoveredId === entry.id) setCloudHover(null);
          });
          btn.addEventListener('focus', function () {
            setCloudHover(entry);
          });
          btn.addEventListener('blur', function () {
            if (cloudHoveredId === entry.id) setCloudHover(null);
          });
          btn.addEventListener('click', function () {
            updateCounterAndDayPills(idx);
            openEntryDetail(entry);
          });

          wrap.appendChild(btn);
          if (idx < entries.length - 1) {
            var sep = document.createElement('span');
            sep.className = 'tt-3d-cloud-sep';
            sep.setAttribute('aria-hidden', 'true');
            sep.textContent = '/';
            wrap.appendChild(sep);
          }
          grid.appendChild(wrap);
          cloudItemButtons.push({ entry: entry, btn: btn });
        })(entries[i], i);
      }
      cloudStage.appendChild(grid);
    }

    function setMode(nextMode) {
      state.mode = nextMode;
      btnRibbonMode.classList.toggle('is-active', nextMode === 'ribbon');
      btnRibbonMode.setAttribute('aria-pressed', nextMode === 'ribbon' ? 'true' : 'false');
      btnIndexMode.classList.toggle('is-active', nextMode === 'index');
      btnIndexMode.setAttribute('aria-pressed', nextMode === 'index' ? 'true' : 'false');

      if (nextMode === 'ribbon') {
        cloudStage.style.display = 'none';
        ribbonStage.style.display = '';
        if (state.cloudRaf) {
          window.cancelAnimationFrame(state.cloudRaf);
          state.cloudRaf = 0;
        }
        scheduleRibbonFrame();
      } else {
        ribbonStage.style.display = 'none';
        ensureCloudBuilt();
        cloudStage.style.display = 'flex';
        if (state.ribbonRaf) {
          window.cancelAnimationFrame(state.ribbonRaf);
          state.ribbonRaf = 0;
        }
      }
    }

    btnRibbonMode.addEventListener('click', function () {
      setMode('ribbon');
    });
    btnIndexMode.addEventListener('click', function () {
      setMode('index');
    });

    // Global wheel & keydown listeners (active only while overlay is open)
    state.onWheel = function (e) {
      if (
        state.mode !== 'ribbon' ||
        fallbackMode ||
        isStopModalOpen() ||
        entries.length === 0 ||
        !state.renderer
      ) {
        return;
      }
      e.preventDefault();
      var strideWorld = state.renderer.getStrideWorld();
      var deltaPx = e.deltaY + e.deltaX;
      targetWorldX += deltaPx * (strideWorld / 520) * 1.15;
      scheduleRibbonFrame();
    };
    window.addEventListener('wheel', state.onWheel, { passive: false });

    state.onKeyDown = function (e) {
      if (e.key === 'Escape') {
        if (isStopModalOpen()) return;
        e.preventDefault();
        closeShowcase();
        return;
      }
      if (
        state.mode !== 'ribbon' ||
        isStopModalOpen() ||
        entries.length === 0
      ) {
        return;
      }
      var tag = (e.target && e.target.tagName) || '';
      if (
        tag === 'INPUT' ||
        tag === 'TEXTAREA' ||
        tag === 'SELECT' ||
        (e.target && e.target.isContentEditable)
      ) {
        return;
      }
      if (fallbackMode || !state.renderer) {
        if (e.key === 'ArrowRight') {
          e.preventDefault();
          jumpToIndex((state.activeIndex + 1) % entries.length);
        } else if (e.key === 'ArrowLeft') {
          e.preventDefault();
          jumpToIndex((state.activeIndex - 1 + entries.length) % entries.length);
        } else if (e.key === 'Enter') {
          var fallbackEntry = entries[state.activeIndex];
          if (fallbackEntry) {
            e.preventDefault();
            openEntryDetail(fallbackEntry);
          }
        }
        return;
      }
      if (e.key === 'ArrowRight') {
        e.preventDefault();
        targetWorldX += state.renderer.getStrideWorld();
        scheduleRibbonFrame();
      } else if (e.key === 'ArrowLeft') {
        e.preventDefault();
        targetWorldX -= state.renderer.getStrideWorld();
        scheduleRibbonFrame();
      } else if (e.key === 'Enter') {
        var entry = entries[state.activeIndex];
        if (entry) {
          e.preventDefault();
          openEntryDetail(entry);
        }
      }
    };
    window.addEventListener('keydown', state.onKeyDown);

    // Pause / resume ribbon RAF when #tt-stop-modal opens or closes
    var modalEl = document.getElementById('tt-stop-modal');
    if (modalEl && typeof MutationObserver !== 'undefined') {
      state.modalObserver = new MutationObserver(function () {
        if (!isStopModalOpen()) {
          scheduleRibbonFrame();
        }
      });
      state.modalObserver.observe(modalEl, {
        attributes: true,
        attributeFilter: ['class', 'aria-hidden'],
      });
    }

    if (entries.length > 0) {
      updateCounterAndDayPills(0);
    }

    closeBtn.focus();
  }

  window.TTShowcase = {
    open: openShowcase,
    close: closeShowcase,
  };
})();
