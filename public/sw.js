/* global self, caches, fetch, URL, Response */
/* Trip Tracker Service Worker — Offline Trip Shell & Web Push (REQ-OFF-03, REQ-REM-06) */

const SHELL_CACHE = 'trip-tracker-shell-v2';
const RUNTIME_CACHE = 'trip-tracker-runtime-v2';

function isImmutableNextAsset(url) {
  if (!url.pathname.startsWith('/_next/static/')) return false;
  if (url.search) return false;
  if (url.pathname.startsWith('/_next/static/development/')) return false;
  if (url.pathname.startsWith('/_next/static/media/')) return true;
  return /[0-9a-f]{8,}\.(js|css|woff2?)$/i.test(url.pathname);
}

const PRECACHE_URLS = [
  '/',
  '/trips',
  '/library',
  '/icon.svg',
  '/pwa-192x192.png',
  '/pwa-512x512.png',
  '/apple-touch-icon.png',
];

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches
      .open(SHELL_CACHE)
      .then((cache) => cache.addAll(PRECACHE_URLS).catch(() => undefined))
      .then(() => self.skipWaiting())
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys
            .filter((k) => k !== SHELL_CACHE && k !== RUNTIME_CACHE)
            .map((k) => caches.delete(k))
        )
      )
      .then(() => self.clients.claim())
  );
});

self.addEventListener('fetch', (event) => {
  const { request } = event;
  if (request.method !== 'GET') return;

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;

  // Never intercept SSE streams, HMR, dev assets, or auth mutations
  if (
    url.pathname.startsWith('/api/notifications/stream') ||
    url.pathname.endsWith('/events') ||
    url.pathname.startsWith('/_next/webpack-hmr') ||
    url.pathname.startsWith('/_next/static/development/')
  ) {
    return;
  }

  // Static icons & immutable hashed Next.js production assets: CacheFirst
  if (
    isImmutableNextAsset(url) ||
    url.pathname.endsWith('.png') ||
    url.pathname.endsWith('.svg') ||
    url.pathname.endsWith('.ico')
  ) {
    event.respondWith(
      caches.match(request).then((cached) => {
        if (cached) return cached;
        return fetch(request).then((response) => {
          if (response.ok) {
            const copy = response.clone();
            caches.open(RUNTIME_CACHE).then((cache) => cache.put(request, copy));
          }
          return response;
        });
      })
    );
    return;
  }

  // Pages & read-only trip/library JSON: NetworkFirst with offline cache fallback
  if (
    request.mode === 'navigate' ||
    url.pathname.startsWith('/api/trips') ||
    url.pathname.startsWith('/api/places') ||
    url.pathname.startsWith('/api/regions')
  ) {
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (response.ok) {
            const copy = response.clone();
            caches.open(RUNTIME_CACHE).then((cache) => cache.put(request, copy));
          }
          return response;
        })
        .catch(() =>
          caches.match(request).then((cached) => {
            if (cached) return cached;
            if (request.mode === 'navigate') {
              return caches.match('/trips').then((fallback) => fallback || caches.match('/'));
            }
            return new Response(
              JSON.stringify({ error: 'Đang ngoại tuyến — chưa có bản lưu cho dữ liệu này.' }),
              { status: 503, headers: { 'Content-Type': 'application/json; charset=utf-8' } }
            );
          })
        )
    );
  }
});

self.addEventListener('push', (event) => {
  let payload = {
    title: 'Trip Tracker nhắc lịch',
    body: 'Bạn có một điểm dừng sắp tới trong lịch trình.',
    url: '/trips',
    tag: 'trip-tracker-reminder',
  };
  try {
    if (event.data) {
      const parsed = event.data.json();
      payload = { ...payload, ...parsed };
    }
  } catch {
    // Use fallback payload
  }

  event.waitUntil(
    self.registration.showNotification(payload.title, {
      body: payload.body,
      icon: '/pwa-192x192.png',
      badge: '/pwa-192x192.png',
      tag: payload.tag,
      data: { url: payload.url || '/trips' },
    })
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const targetUrl =
    (event.notification.data && typeof event.notification.data.url === 'string'
      ? event.notification.data.url
      : '/trips') || '/trips';

  event.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then((clients) => {
      for (const client of clients) {
        if ('focus' in client && client.url.includes(self.location.origin)) {
          client.focus();
          if ('navigate' in client) {
            return client.navigate(targetUrl);
          }
          return client;
        }
      }
      if (self.clients.openWindow) {
        return self.clients.openWindow(targetUrl);
      }
      return undefined;
    })
  );
});
