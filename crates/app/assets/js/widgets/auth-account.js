(function () {
  'use strict';

  var pendingSecret = '';

  function apiCall(url, opts) {
    var fn = (window.TT && window.TT.api) || window.ttApi;
    return fn(url, opts);
  }

  function toast(msg, isErr) {
    if (typeof window.ttToast === 'function') window.ttToast(msg, !!isErr);
  }

  function esc(s) {
    if (typeof window.ttEsc === 'function') return window.ttEsc(s);
    return String(s == null ? '' : s)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  async function copyText(text, okMsg) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(text);
        toast(okMsg || 'Đã sao chép!');
        return;
      }
    } catch (_) {}
    toast('Không thể tự động sao chép, vui lòng chọn và sao chép thủ công.', true);
  }

  async function start2faSetup() {
    var box = document.getElementById('twofa-box');
    var btn = document.getElementById('twofa-setup-btn');
    if (btn) btn.disabled = true;
    try {
      var res = await apiCall('/api/auth/2fa/setup', { method: 'POST', body: {} });
      var secret = res && res.secretBase32 ? String(res.secretBase32) : '';
      var uri = res && res.otpauthUri ? String(res.otpauthUri) : '';
      if (!secret || !uri) {
        throw new Error('Máy chủ không trả về thông tin thiết lập 2FA hợp lệ.');
      }
      pendingSecret = secret;

      var qrHtml = '';
      if (window.TTQrCode && typeof window.TTQrCode.toSvg === 'function') {
        qrHtml = '<div style="background:#fff;padding:10px;border-radius:10px;display:inline-block;border:1px solid var(--border);">' +
          window.TTQrCode.toSvg(uri, 196) +
          '</div>';
      }

      if (box) {
        box.innerHTML =
          '<div style="display:flex;flex-direction:column;gap:12px;">' +
            '<div>' +
              '<strong>Bước 1: Quét mã QR bằng ứng dụng xác thực</strong>' +
              '<p class="tt-muted" style="margin:4px 0 8px;font-size:0.86rem;">Dùng Google Authenticator, 1Password, hoặc Authy để quét mã QR bên dưới (mã được tạo cục bộ trên trình duyệt).</p>' +
              qrHtml +
            '</div>' +
            '<div>' +
              '<label class="tt-label" style="font-size:0.84rem;">Hoặc nhập khóa bí mật thủ công:</label>' +
              '<div class="tt-row" style="gap:8px;align-items:center;">' +
                '<code id="twofa-secret-text" style="padding:6px 10px;border-radius:8px;background:var(--surface);border:1px solid var(--border);font-size:0.88rem;word-break:break-all;">' + esc(secret) + '</code>' +
                '<button type="button" id="twofa-copy-secret-btn" class="tt-btn tt-btn-outline tt-btn-sm">Sao chép khóa</button>' +
              '</div>' +
            '</div>' +
            '<form id="twofa-enable-form">' +
              '<div class="tt-field">' +
                '<label class="tt-label" for="twofa-enable-code">Bước 2: Nhập mã OTP 6 chữ số để kích hoạt</label>' +
                '<input class="tt-input" id="twofa-enable-code" inputmode="numeric" pattern="[0-9]{6}" maxlength="6" required autocomplete="one-time-code" placeholder="000000">' +
              '</div>' +
              '<div id="twofa-enable-error" class="tt-muted" style="display:none;color:var(--danger);font-size:0.86rem;margin-bottom:8px;"></div>' +
              '<button type="submit" id="twofa-enable-btn" class="tt-btn tt-btn-primary tt-btn-sm">Xác nhận &amp; Bật 2FA</button>' +
            '</form>' +
          '</div>';
        box.style.display = 'block';

        var copyBtn = document.getElementById('twofa-copy-secret-btn');
        if (copyBtn) {
          copyBtn.addEventListener('click', function () {
            copyText(pendingSecret, 'Đã sao chép khóa bí mật 2FA');
          });
        }
        var enableForm = document.getElementById('twofa-enable-form');
        if (enableForm) {
          enableForm.addEventListener('submit', submit2faEnable);
        }
        var codeInput = document.getElementById('twofa-enable-code');
        if (codeInput) codeInput.focus();
      }
    } catch (err) {
      toast(err.message || 'Không thể khởi tạo 2FA.', true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function submit2faEnable(e) {
    e.preventDefault();
    var codeEl = document.getElementById('twofa-enable-code');
    var errEl = document.getElementById('twofa-enable-error');
    var submitBtn = document.getElementById('twofa-enable-btn');
    var box = document.getElementById('twofa-box');
    var code = codeEl ? codeEl.value.trim() : '';

    if (errEl) errEl.style.display = 'none';
    if (!/^[0-9]{6}$/.test(code)) {
      if (errEl) {
        errEl.textContent = 'Vui lòng nhập đúng 6 chữ số từ ứng dụng xác thực.';
        errEl.style.display = 'block';
      }
      return;
    }
    if (!pendingSecret) {
      toast('Phiên thiết lập 2FA đã hết hạn, vui lòng nhấn Thiết lập 2FA lại.', true);
      return;
    }

    if (submitBtn) submitBtn.disabled = true;
    try {
      var res = await apiCall('/api/auth/2fa/enable', {
        method: 'POST',
        body: { secretBase32: pendingSecret, code: code }
      });
      pendingSecret = '';
      var codes = Array.isArray(res && res.recoveryCodes) ? res.recoveryCodes : [];
      var statusEl = document.getElementById('twofa-status');
      if (statusEl) {
        statusEl.innerHTML = '<strong style="color:var(--success);">Đã bật</strong>';
      }
      var setupBtn = document.getElementById('twofa-setup-btn');
      if (setupBtn) setupBtn.style.display = 'none';

      if (box) {
        var listHtml = codes.map(function (rc) {
          return '<code style="padding:6px 8px;border-radius:8px;background:var(--surface);border:1px solid var(--border);text-align:center;font-weight:600;">' + esc(rc) + '</code>';
        }).join('');
        box.innerHTML =
          '<div style="display:flex;flex-direction:column;gap:10px;">' +
            '<strong style="color:var(--success);">2FA đã được bật thành công!</strong>' +
            '<p style="margin:0;font-size:0.88rem;color:var(--danger);font-weight:600;">Lưu lại 8 mã dự phòng bên dưới ngay bây giờ. Các mã này chỉ hiển thị một lần duy nhất và sẽ biến mất khi bạn rời trang hoặc tải lại.</p>' +
            '<div style="display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:8px;">' + listHtml + '</div>' +
            '<div class="tt-row" style="gap:8px;">' +
              '<button type="button" id="twofa-copy-codes-btn" class="tt-btn tt-btn-outline tt-btn-sm">Sao chép tất cả mã dự phòng</button>' +
            '</div>' +
          '</div>';
        box.style.display = 'block';
        var copyCodesBtn = document.getElementById('twofa-copy-codes-btn');
        if (copyCodesBtn) {
          copyCodesBtn.addEventListener('click', function () {
            copyText(codes.join('\n'), 'Đã sao chép 8 mã dự phòng');
          });
        }
      }
      toast('Đã kích hoạt xác thực hai lớp (2FA)');
    } catch (err) {
      if (errEl) {
        errEl.textContent = err.message || 'Mã OTP không đúng.';
        errEl.style.display = 'block';
      }
      toast(err.message || 'Không thể bật 2FA.', true);
    } finally {
      if (submitBtn) submitBtn.disabled = false;
    }
  }

  function toggleDisableForm() {
    var box = document.getElementById('twofa-disable-box');
    if (!box) return;
    var open = box.style.display === 'none' || !box.style.display;
    box.style.display = open ? 'block' : 'none';
    if (open) {
      var input = document.getElementById('twofa-disable-code');
      if (input) input.focus();
    }
  }

  async function submit2faDisable(e) {
    e.preventDefault();
    var codeEl = document.getElementById('twofa-disable-code');
    var errEl = document.getElementById('twofa-disable-error');
    var btn = document.getElementById('twofa-disable-submit');
    var code = codeEl ? codeEl.value.trim() : '';
    if (errEl) errEl.style.display = 'none';
    if (!code || code.length < 6) {
      if (errEl) {
        errEl.textContent = 'Vui lòng nhập mã OTP 6 chữ số hoặc mã dự phòng.';
        errEl.style.display = 'block';
      }
      return;
    }
    if (btn) btn.disabled = true;
    try {
      await apiCall('/api/auth/2fa/disable', { method: 'POST', body: { code: code } });
      toast('Đã tắt 2FA');
      window.location.reload();
    } catch (err) {
      if (errEl) {
        errEl.textContent = err.message || 'Không thể tắt 2FA.';
        errEl.style.display = 'block';
      }
      toast(err.message || 'Không thể tắt 2FA.', true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function submitDeleteAccount(e) {
    e.preventDefault();
    var errEl = document.getElementById('delete-account-error');
    var btn = document.getElementById('delete-account-btn');
    var actionEl = document.querySelector('input[name="publishedPostsAction"]:checked');
    var phraseEl = document.getElementById('delete-confirm-phrase');
    var passEl = document.getElementById('delete-confirm-password');

    if (errEl) errEl.style.display = 'none';

    var action = actionEl ? actionEl.value : '';
    if (action !== 'anonymize' && action !== 'delete') {
      if (errEl) {
        errEl.textContent = 'Vui lòng chọn cách xử lý bài viết đã đăng.';
        errEl.style.display = 'block';
      }
      return;
    }

    var phrase = phraseEl ? phraseEl.value.trim().toUpperCase() : '';
    if (phrase !== 'XOA TAI KHOAN') {
      if (errEl) {
        errEl.textContent = 'Vui lòng nhập chính xác cụm từ "XOA TAI KHOAN" (không dấu).';
        errEl.style.display = 'block';
      }
      if (phraseEl) phraseEl.focus();
      return;
    }

    var password = passEl ? passEl.value : '';
    var payload = {
      publishedPostsAction: action,
      confirmPhrase: 'XOA TAI KHOAN',
      password: password ? password : null
    };

    if (btn) btn.disabled = true;
    try {
      await apiCall('/api/account/delete', { method: 'POST', body: payload });
      if (typeof window.ttPurgePrivateCaches === 'function') {
        try { await window.ttPurgePrivateCaches(); } catch (_) {}
      }
      toast('Tài khoản đã được xóa.');
      window.location.href = '/';
    } catch (err) {
      if (errEl) {
        errEl.textContent = err.message || 'Không thể xóa tài khoản.';
        errEl.style.display = 'block';
      }
      toast(err.message || 'Không thể xóa tài khoản.', true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  document.addEventListener('DOMContentLoaded', function () {
    var setupBtn = document.getElementById('twofa-setup-btn');
    if (setupBtn) setupBtn.addEventListener('click', start2faSetup);

    var disableBtn = document.getElementById('twofa-disable-toggle-btn');
    if (disableBtn) disableBtn.addEventListener('click', toggleDisableForm);

    var disableForm = document.getElementById('twofa-disable-form');
    if (disableForm) disableForm.addEventListener('submit', submit2faDisable);

    var deleteForm = document.getElementById('delete-account-form');
    if (deleteForm) deleteForm.addEventListener('submit', submitDeleteAccount);
  });
})();
