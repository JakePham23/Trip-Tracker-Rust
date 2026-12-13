(function () {
  'use strict';

  function apiCall(url, opts) {
    var fn = (window.TT && window.TT.api) || window.ttApi;
    return fn(url, opts);
  }

  function toast(msg, isErr) {
    if (typeof window.ttToast === 'function') window.ttToast(msg, !!isErr);
  }

  var BOOL_FIELDS = [
    ['notif-enabled', 'enabled'],
    ['notif-before-stop-enabled', 'beforeStopEnabled'],
    ['notif-eve-early-enabled', 'eveEarlyEnabled'],
    ['notif-morning-summary-enabled', 'morningSummaryEnabled'],
    ['notif-departure-enabled', 'departureEnabled'],
    ['notif-overdue-checkin-enabled', 'overdueCheckinEnabled'],
    ['notif-quiet-hours-enabled', 'quietHoursEnabled'],
    ['notif-allow-sunrise', 'allowEarlySunriseInQuietHours']
  ];

  function applySettingsToForm(s) {
    if (!s || typeof s !== 'object') return;
    BOOL_FIELDS.forEach(function (pair) {
      var el = document.getElementById(pair[0]);
      if (el && typeof s[pair[1]] === 'boolean') {
        el.checked = s[pair[1]];
      }
    });
    var bsm = document.getElementById('notif-before-stop-minutes');
    if (bsm && s.beforeStopMinutes != null) bsm.value = String(s.beforeStopMinutes);

    var mpd = document.getElementById('notif-max-per-day');
    if (mpd && s.maxPerDay != null) mpd.value = String(s.maxPerDay);

    var qhs = document.getElementById('notif-quiet-start');
    if (qhs && s.quietHoursStart) qhs.value = String(s.quietHoursStart);

    var qhe = document.getElementById('notif-quiet-end');
    if (qhe && s.quietHoursEnd) qhe.value = String(s.quietHoursEnd);
  }

  var _vapidPublicKey = '';

  function urlBase64ToUint8Array(base64String) {
    var padding = '='.repeat((4 - (base64String.length % 4)) % 4);
    var base64 = (base64String + padding).replace(/-/g, '+').replace(/_/g, '/');
    var rawData = window.atob(base64);
    var outputArray = new Uint8Array(rawData.length);
    for (var i = 0; i < rawData.length; ++i) {
      outputArray[i] = rawData.charCodeAt(i);
    }
    return outputArray;
  }

  async function syncPushToggleUi(statusEl, pushCount) {
    if (!statusEl) return;
    statusEl.textContent = 'Thiết bị Web Push đã đăng ký: ' + pushCount + ' ';
    if (!('serviceWorker' in navigator) || !('PushManager' in window)) return;
    if (!_vapidPublicKey) return;

    try {
      var reg = await navigator.serviceWorker.ready;
      var sub = await reg.pushManager.getSubscription();
      var btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'tt-btn tt-btn-outline tt-btn-sm';
      btn.style.marginLeft = '8px';
      btn.textContent = sub ? 'Tắt Web Push trên thiết bị này' : 'Bật Web Push trên thiết bị này';
      btn.addEventListener('click', async function () {
        btn.disabled = true;
        try {
          if (sub) {
            await apiCall('/api/push/subscriptions', {
              method: 'DELETE',
              body: { endpoint: sub.endpoint }
            });
            await sub.unsubscribe();
            toast('Đã tắt thông báo đẩy trên thiết bị này');
          } else {
            var perm = await Notification.requestPermission();
            if (perm !== 'granted') {
              toast('Trình duyệt chưa cấp quyền thông báo.', true);
              btn.disabled = false;
              return;
            }
            var created = await reg.pushManager.subscribe({
              userVisibleOnly: true,
              applicationServerKey: urlBase64ToUint8Array(_vapidPublicKey)
            });
            var jsonSub = created.toJSON();
            await apiCall('/api/push/subscriptions', {
              method: 'POST',
              body: {
                endpoint: jsonSub.endpoint,
                keys: jsonSub.keys
              }
            });
            toast('Đã bật thông báo đẩy trên thiết bị này');
          }
          await loadPreferences();
        } catch (err) {
          toast((err && err.message) || 'Không thể cập nhật đăng ký Web Push.', true);
          btn.disabled = false;
        }
      });
      statusEl.appendChild(btn);
    } catch (_) {}
  }

  async function loadPreferences() {
    var form = document.getElementById('notif-prefs-form');
    if (!form) return;
    var statusEl = document.getElementById('notif-prefs-status');
    try {
      var res = await apiCall('/api/notifications/preferences', { method: 'GET' });
      if (res && res.settings) {
        applySettingsToForm(res.settings);
      }
      _vapidPublicKey = (res && res.vapidPublicKey) || '';
      if (statusEl) {
        var pushCount = Number((res && res.pushSubscriptionCount) || 0);
        await syncPushToggleUi(statusEl, pushCount);
      }
    } catch (err) {
      if (statusEl) statusEl.textContent = 'Không thể tải cài đặt thông báo.';
      toast(err.message || 'Không thể tải cài đặt thông báo.', true);
    }
  }

  async function savePreferences(e) {
    e.preventDefault();
    var errEl = document.getElementById('notif-prefs-error');
    var btn = document.getElementById('notif-prefs-save-btn');
    if (errEl) errEl.style.display = 'none';

    var payload = {};
    BOOL_FIELDS.forEach(function (pair) {
      var el = document.getElementById(pair[0]);
      if (el) payload[pair[1]] = !!el.checked;
    });

    var bsm = parseInt((document.getElementById('notif-before-stop-minutes') || {}).value || '30', 10);
    var mpd = parseInt((document.getElementById('notif-max-per-day') || {}).value || '4', 10);
    var qhs = ((document.getElementById('notif-quiet-start') || {}).value || '22:00').trim();
    var qhe = ((document.getElementById('notif-quiet-end') || {}).value || '06:00').trim();

    if (isNaN(bsm) || bsm < 5 || bsm > 180) {
      if (errEl) {
        errEl.textContent = 'Thời gian nhắc trước điểm dừng phải từ 5 đến 180 phút.';
        errEl.style.display = 'block';
      }
      return;
    }
    if (isNaN(mpd) || mpd < 1 || mpd > 20) {
      if (errEl) {
        errEl.textContent = 'Số thông báo tối đa mỗi ngày phải từ 1 đến 20.';
        errEl.style.display = 'block';
      }
      return;
    }
    var hhmmRe = /^([01]\d|2[0-3]):[0-5]\d$/;
    if (!hhmmRe.test(qhs) || !hhmmRe.test(qhe)) {
      if (errEl) {
        errEl.textContent = 'Giờ yên lặng phải đúng định dạng HH:MM.';
        errEl.style.display = 'block';
      }
      return;
    }

    payload.beforeStopMinutes = bsm;
    payload.maxPerDay = mpd;
    payload.quietHoursStart = qhs;
    payload.quietHoursEnd = qhe;

    if (btn) btn.disabled = true;
    try {
      var res = await apiCall('/api/notifications/preferences', {
        method: 'PATCH',
        body: payload
      });
      if (res && res.settings) applySettingsToForm(res.settings);
      toast('Đã lưu cài đặt thông báo');
    } catch (err) {
      if (errEl) {
        errEl.textContent = err.message || 'Không thể lưu cài đặt.';
        errEl.style.display = 'block';
      }
      toast(err.message || 'Không thể lưu cài đặt.', true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function sendTestNotification() {
    var btn = document.getElementById('notif-test-btn');
    if (btn) btn.disabled = true;
    try {
      var res = await apiCall('/api/notifications/test', { method: 'POST', body: {} });
      toast('Đã gửi thông báo thử nghiệm!');
      var list = document.getElementById('notif-list');
      if (list && res && res.notification) {
        var n = res.notification;
        var card = document.createElement('div');
        card.className = 'tt-card';
        var header = document.createElement('div');
        header.className = 'tt-between';
        var strong = document.createElement('strong');
        strong.textContent = n.title || 'Thông báo thử';
        var time = document.createElement('span');
        time.className = 'tt-muted';
        time.style.fontSize = '0.8rem';
        time.textContent = 'Vừa xong';
        header.appendChild(strong);
        header.appendChild(time);
        var body = document.createElement('p');
        body.className = 'tt-muted';
        body.style.margin = '0';
        body.textContent = n.body || '';
        card.appendChild(header);
        card.appendChild(body);
        list.prepend(card);
      }
    } catch (err) {
      toast(err.message || 'Không thể gửi thông báo thử.', true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function readAll() {
    var btn = document.getElementById('notif-read-all-btn');
    if (btn) btn.disabled = true;
    try {
      await apiCall('/api/notifications/read-all', { method: 'POST', body: {} });
      toast('Đã đánh dấu tất cả là đã đọc');
      window.location.reload();
    } catch (err) {
      toast(err.message || 'Không thể cập nhật trạng thái thông báo.', true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  function prependNotificationCard(n) {
    var list = document.getElementById('notif-list');
    if (!list || !n) return;
    var card = document.createElement('div');
    card.className = 'tt-card';
    var header = document.createElement('div');
    header.className = 'tt-between';
    var strong = document.createElement('strong');
    strong.textContent = n.title || 'Thông báo mới';
    var time = document.createElement('span');
    time.className = 'tt-muted';
    time.style.fontSize = '0.8rem';
    time.textContent = 'Vừa xong';
    header.appendChild(strong);
    header.appendChild(time);
    var body = document.createElement('p');
    body.className = 'tt-muted';
    body.style.margin = '0';
    body.textContent = n.body || '';
    card.appendChild(header);
    card.appendChild(body);
    list.prepend(card);
  }

  function connectNotificationsStream() {
    var list = document.getElementById('notif-list');
    if (!list) return;
    var connectFn = (window.TT && window.TT.sse && typeof window.TT.sse.connect === 'function')
      ? window.TT.sse.connect
      : function (u, h) {
          if (typeof EventSource === 'undefined') return null;
          var es = new EventSource(u, { withCredentials: true });
          Object.keys(h || {}).forEach(function (k) { es.addEventListener(k, h[k]); });
          return es;
        };

    var es = connectFn('/api/notifications/stream', {
      notification: function (ev) {
        try {
          var n = JSON.parse(ev.data || '{}');
          prependNotificationCard(n);
          if (n.title) toast(n.title);
        } catch (_) {}
      },
      resync: function () {
        apiCall('/api/notifications?limit=20', { method: 'GET' }).catch(function () {});
      }
    });

    window.addEventListener('pagehide', function () {
      if (es && typeof es.close === 'function') es.close();
    });
  }

  document.addEventListener('DOMContentLoaded', function () {
    loadPreferences();
    connectNotificationsStream();
    var form = document.getElementById('notif-prefs-form');
    if (form) form.addEventListener('submit', savePreferences);
    var testBtn = document.getElementById('notif-test-btn');
    if (testBtn) testBtn.addEventListener('click', sendTestNotification);
    var readAllBtn = document.getElementById('notif-read-all-btn');
    if (readAllBtn) readAllBtn.addEventListener('click', readAll);
  });
})();
