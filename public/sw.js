/* global self, caches, fetch, URL, Request, Response, Headers */
/* Trip Tracker Service Worker — Offline Shell, Cache Safety & Web Push (SPEC-005) */

const SHELL_PREFIX = 'tt-shell-';
const PUBLIC_RUNTIME_CACHE = 'tt-public-runtime-v2';
const PRIVATE_RUNTIME_CACHE = 'tt-private-runtime-v1';
const MAX_PRIVATE_MEDIA_ITEMS = 150;
const PUBLIC_SHELL_PAGES = ['/', '/explore', '/library', '/trips/public'];

let activeShellCache = null;

function hasCacheDirective(response, directive) {
  const cc = (response.headers.get('Cache-Control') || '').toLowerCase();
  return cc.split(',').some((part) => part.trim() === directive);
}

function isPublicCacheable(response) {
  if (!response || !response.ok) return false;
  return !hasCacheDirective(response, 'no-store') && !hasCacheDirective(response, 'private');
}

function isNoStore(response) {
  return !response || hasCacheDirective(response, 'no-store');
}

async function resolveActiveShellCache() {
  if (activeShellCache) return activeShellCache;
  try {
    const cachedManifest = await caches.match('/assets-manifest.json');
    if (cachedManifest) {
      const data = await cachedManifest.json();
      if (data && typeof data.version === 'string' && data.version) {
        activeShellCache = SHELL_PREFIX + data.version;
        return activeShellCache;
      }
    }
  } catch {
    // Ignore parse error and fall back to cache key scan
  }
  const keys = await caches.keys();
  const shellKeys = keys.filter((k) => k.startsWith(SHELL_PREFIX));
  return shellKeys.length ? shellKeys[shellKeys.length - 1] : null;
}

async function purgePrivateCaches() {
  const keys = await caches.keys();
  await Promise.all(
    keys
      .filter((k) => k === PRIVATE_RUNTIME_CACHE || k.startsWith('tt-private-') || k.startsWith('trip-tracker-runtime-'))
      .map((k) => caches.delete(k))
  );
}

async function trimPrivateMediaCache(cache) {
  const keys = await cache.keys();
  if (keys.length <= MAX_PRIVATE_MEDIA_ITEMS) return;
  const excess = keys.length - MAX_PRIVATE_MEDIA_ITEMS;
  await Promise.all(keys.slice(0, excess).map((k) => cache.delete(k)));
}

async function handleSignedMediaRequest(request, url) {
  const expParam = url.searchParams.get('exp');
  const exp = expParam !== null && expParam !== '' ? Number(expParam) : NaN;
  const nowSec = Math.floor(Date.now() / 1000);
  const variant = url.searchParams.get('variant') || '';
  const canonicalKey = new Request(url.origin + url.pathname + '?variant=' + encodeURIComponent(variant));

  const privateCache = await caches.open(PRIVATE_RUNTIME_CACHE);

  if (Number.isFinite(exp) && nowSec >= exp) {
    await privateCache.delete(canonicalKey);
    return new Response(
      JSON.stringify({ error: 'Liên kết media đã hết hạn.' }),
      { status: 503, headers: { 'Content-Type': 'application/json; charset=utf-8' } }
    );
  }

  const cached = await privateCache.match(canonicalKey);
  if (cached) {
    const cachedExpHeader = cached.headers.get('X-TT-Media-Exp');
    const cachedExp = cachedExpHeader ? Number(cachedExpHeader) : NaN;
    if (Number.isFinite(cachedExp) && nowSec >= cachedExp) {
      await privateCache.delete(canonicalKey);
    } else {
      return cached;
    }
  }

  try {
    const response = await fetch(request);
    if (response.status === 401 || response.status === 403) {
      await privateCache.delete(canonicalKey);
      return response;
    }
    if (response.ok && !isNoStore(response)) {
      const headers = new Headers(response.headers);
      if (Number.isFinite(exp)) {
        headers.set('X-TT-Media-Exp', String(exp));
      }
      const body = await response.clone().arrayBuffer();
      const toStore = new Response(body, {
        status: response.status,
        statusText: response.statusText,
        headers,
      });
      await privateCache.put(canonicalKey, toStore);
      await trimPrivateMediaCache(privateCache);
    }
    return response;
  } catch {
    return new Response(
      JSON.stringify({ error: 'Đang ngoại tuyến — chưa có bản lưu cho media này.' }),
      { status: 503, headers: { 'Content-Type': 'application/json; charset=utf-8' } }
    );
  }
}

self.addEventListener('install', (event) => {
  event.waitUntil(
    (async () => {
      const manifestRes = await fetch('/assets-manifest.json', { cache: 'no-store' });
      if (!manifestRes.ok) {
        throw new Error('Failed to fetch /assets-manifest.json: ' + manifestRes.status);
      }
      const manifest = await manifestRes.clone().json();
      if (!manifest || typeof manifest.version !== 'string' || !Array.isArray(manifest.precache)) {
        throw new Error('Invalid /assets-manifest.json payload');
      }

      const shellCacheName = SHELL_PREFIX + manifest.version;
      activeShellCache = shellCacheName;

      const urls = Array.from(new Set([...PUBLIC_SHELL_PAGES, ...manifest.precache]));
      const cache = await caches.open(shellCacheName);
      await cache.put('/assets-manifest.json', manifestRes);
      await cache.addAll(urls);
      await self.skipWaiting();
    })()
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      const keepShell = await resolveActiveShellCache();
      const keys = await caches.keys();
      await Promise.all(
        keys
          .filter((k) => k !== keepShell && k !== PUBLIC_RUNTIME_CACHE && k !== PRIVATE_RUNTIME_CACHE)
          .map((k) => caches.delete(k))
      );
      await self.clients.claim();
    })()
  );
});

self.addEventListener('message', (event) => {
  if (event.data && event.data.type === 'TT_LOGOUT_PURGE') {
    event.waitUntil(purgePrivateCaches());
  }
});

self.addEventListener('fetch', (event) => {
  const { request } = event;
  if (request.method !== 'GET') return;

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;

  // Never intercept auth endpoints or SSE streams
  if (
    url.pathname.startsWith('/api/auth/') ||
    url.pathname === '/api/notifications/stream' ||
    url.pathname === '/api/realtime/stream' ||
    url.pathname.endsWith('/events')
  ) {
    return;
  }

  // Signed /api/media/* URLs with 1h exp TTL
  if (url.pathname.startsWith('/api/media/')) {
    event.respondWith(handleSignedMediaRequest(request, url));
    return;
  }

  // Static vendor, embedded assets, seed images, and icons:
  // Unversioned /assets/css/ or /assets/js/ use NetworkFirst to avoid stale layout after deploy;
  // versioned (?v=...) assets, vendor, seed-images, and icons use CacheFirst.
  if (
    (url.pathname.startsWith('/assets/css/') || url.pathname.startsWith('/assets/js/')) &&
    !url.searchParams.has('v')
  ) {
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (isPublicCacheable(response)) {
            const copy = response.clone();
            caches.open(PUBLIC_RUNTIME_CACHE).then((cache) => cache.put(request, copy));
          }
          return response;
        })
        .catch(() => caches.match(request))
    );
    return;
  }

  if (
    url.pathname.startsWith('/vendor/') ||
    url.pathname.startsWith('/assets/') ||
    url.pathname.startsWith('/seed-images/') ||
    /\.(png|svg|ico|woff2)$/i.test(url.pathname)
  ) {
    event.respondWith(
      caches.match(request).then((cached) => {
        if (cached) return cached;
        return fetch(request).then((response) => {
          if (isPublicCacheable(response)) {
            const copy = response.clone();
            caches.open(PUBLIC_RUNTIME_CACHE).then((cache) => cache.put(request, copy));
          }
          return response;
        });
      })
    );
    return;
  }

  // Public shell pages & public catalog JSON: NetworkFirst
  if (
    PUBLIC_SHELL_PAGES.includes(url.pathname) ||
    url.pathname.startsWith('/api/places') ||
    url.pathname.startsWith('/api/regions') ||
    url.pathname.startsWith('/api/trips/public')
  ) {
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (isPublicCacheable(response)) {
            const copy = response.clone();
            caches.open(PUBLIC_RUNTIME_CACHE).then((cache) => cache.put(request, copy));
          }
          return response;
        })
        .catch(() =>
          caches.match(request).then((cached) => {
            if (cached) return cached;
            if (request.mode === 'navigate') {
              return caches.match('/');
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
