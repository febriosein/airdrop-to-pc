'use strict';

// QuickDrop page for Safari on iPhone/iPad.
//
// Credentials arrive in the URL fragment of the QR code, which browsers never
// send to the server:
//   #c=<code>   one-time pairing code, exchanged here for this device's own
//               token (daemon);
//   #t=<token>  a token shared by all phones (`qd bridge`).
// The token is kept in localStorage and sent as a Bearer header.
// All server-provided text is inserted with textContent (never innerHTML).

(async function () {
  const TOKEN_KEY = 'quickdrop-token';
  const $ = (id) => document.getElementById(id);

  function showError(message) {
    $('error').textContent = message;
    $('error').hidden = !message;
  }

  // The name the PC lists this device under; it can only tell the kind.
  function deviceName() {
    const agent = navigator.userAgent;
    if (/iPad/.test(agent)) return 'iPad';
    if (/iPhone/.test(agent)) return 'iPhone';
    if (/Macintosh/.test(agent)) return navigator.maxTouchPoints > 1 ? 'iPad' : 'Mac';
    if (/Android/.test(agent)) return 'Android';
    return 'Peramban';
  }

  const fragment = new URLSearchParams(location.hash.slice(1));
  const pairingCode = fragment.get('c');
  if (fragment.get('t')) {
    localStorage.setItem(TOKEN_KEY, fragment.get('t'));
  }
  if (pairingCode || fragment.get('t')) {
    history.replaceState(null, '', location.pathname);
  }
  // Scanning a new QR while this page is open only changes the fragment, which
  // does not reload the page; reload so the new credential is picked up.
  window.addEventListener('hashchange', () => {
    const next = new URLSearchParams(location.hash.slice(1));
    if (next.get('t') || next.get('c')) location.reload();
  });

  if (pairingCode) {
    $('device').textContent = 'Menghubungkan perangkat ini…';
    let problem = '';
    try {
      const res = await fetch('/api/v2/pair', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ code: pairingCode, name: deviceName() }),
      });
      if (res.ok) {
        localStorage.setItem(TOKEN_KEY, (await res.json()).token);
      } else if (res.status === 429) {
        problem = 'Terlalu banyak percobaan. Tunggu 5 menit, lalu buat QR baru di PC.';
      } else {
        problem = 'QR ini sudah dipakai atau kedaluwarsa. Buat QR baru di PC.';
      }
    } catch (e) {
      problem = 'PC tidak bisa dihubungi: ' + e.message;
    }
    // A used QR does not matter to a device that is already paired.
    if (problem && !localStorage.getItem(TOKEN_KEY)) {
      $('device').textContent = '';
      showError(problem);
      return;
    }
  }

  const token = localStorage.getItem(TOKEN_KEY);
  if (!token) {
    $('device').textContent = '';
    $('no-token').hidden = false;
    return;
  }
  const authHeader = 'Bearer ' + token;

  async function api(path, options) {
    const opts = options || {};
    const headers = Object.assign({ Authorization: authHeader }, opts.headers || {});
    const res = await fetch(path, Object.assign({}, opts, { headers }));
    if (res.status === 401) {
      localStorage.removeItem(TOKEN_KEY);
      throw new Error('Token ditolak. Pindai ulang QR di PC.');
    }
    if (!res.ok) {
      let message = res.status + ' ' + res.statusText;
      try { message = (await res.json()).error || message; } catch (_) { /* not JSON */ }
      throw new Error(message);
    }
    return res;
  }

  function formatSize(bytes) {
    const units = ['B', 'KB', 'MB', 'GB'];
    let value = bytes;
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
    return (unit === 0 ? Math.round(value) : value.toFixed(1)) + ' ' + units[unit];
  }

  function listItem(listId, title) {
    const li = document.createElement('li');
    const name = document.createElement('span');
    name.className = 'name';
    name.textContent = title;
    const status = document.createElement('span');
    status.className = 'muted';
    li.append(name, status);
    $(listId).prepend(li);
    return { li, status };
  }

  // XHR instead of fetch: fetch has no upload progress.
  function upload(file) {
    const { li, status } = listItem('uploads', file.name || 'file');
    const bar = document.createElement('progress');
    bar.max = 1;
    bar.value = 0;
    li.append(bar);
    status.textContent = formatSize(file.size);

    return new Promise((resolve) => {
      const xhr = new XMLHttpRequest();
      const started = performance.now();
      xhr.open('PUT', '/api/v1/upload/' + encodeURIComponent(file.name || 'file'));
      xhr.setRequestHeader('Authorization', authHeader);
      xhr.upload.onprogress = (e) => { if (e.lengthComputable) bar.value = e.loaded / e.total; };
      xhr.onload = () => {
        bar.remove();
        if (xhr.status >= 200 && xhr.status < 300) {
          const seconds = Math.max((performance.now() - started) / 1000, 0.001);
          status.textContent = 'terkirim · ' + formatSize(file.size / seconds) + '/s';
          li.classList.add('ok');
        } else {
          let message = 'HTTP ' + xhr.status;
          try { message = JSON.parse(xhr.responseText).error || message; } catch (_) { /* ignore */ }
          status.textContent = 'gagal: ' + message;
          li.classList.add('failed');
        }
        resolve();
      };
      xhr.onerror = () => {
        bar.remove();
        status.textContent = 'gagal: koneksi terputus';
        li.classList.add('failed');
        resolve();
      };
      xhr.send(file);
    });
  }

  $('files').addEventListener('change', async (event) => {
    const files = Array.from(event.target.files || []);
    event.target.value = '';
    for (const file of files) {
      await upload(file);
    }
  });

  $('send-text').addEventListener('click', async () => {
    const text = $('text').value;
    if (!text.trim()) return;
    $('text-status').textContent = 'Mengirim…';
    try {
      await api('/api/v1/text', {
        method: 'POST',
        headers: { 'Content-Type': 'text/plain; charset=utf-8' },
        body: text,
      });
      $('text').value = '';
      $('text-status').textContent = 'Terkirim.';
    } catch (e) {
      $('text-status').textContent = 'Gagal: ' + e.message;
    }
  });

  async function loadOutbox() {
    const list = $('outbox');
    try {
      const data = await (await api('/api/v1/outbox')).json();
      list.replaceChildren();
      if (data.files.length === 0) {
        const li = document.createElement('li');
        li.className = 'muted';
        li.textContent = 'Tidak ada file yang dibagikan PC.';
        list.append(li);
        return;
      }
      for (const file of data.files) {
        const li = document.createElement('li');
        const link = document.createElement('a');
        link.href = file.url;
        link.setAttribute('download', file.name);
        link.textContent = file.name;
        const size = document.createElement('span');
        size.className = 'muted';
        size.textContent = formatSize(file.size);
        li.append(link, size);
        list.append(li);
      }
    } catch (e) {
      list.replaceChildren();
      showError(e.message);
    }
  }

  $('refresh').addEventListener('click', loadOutbox);

  $('copy-auth').addEventListener('click', () => {
    // navigator.clipboard needs HTTPS; fall back to selecting the field.
    const field = $('shortcut-auth');
    const done = (ok) => { $('copy-status').textContent = ok ? 'Tersalin.' : 'Pilih teks di kolom lalu salin manual.'; };
    if (navigator.clipboard && window.isSecureContext) {
      navigator.clipboard.writeText(field.value).then(() => done(true), () => done(false));
      return;
    }
    field.focus();
    field.setSelectionRange(0, field.value.length);
    let ok = false;
    try { ok = document.execCommand('copy'); } catch (_) { ok = false; }
    done(ok);
  });
  for (const id of ['shortcut-url', 'shortcut-auth']) {
    $(id).addEventListener('focus', (e) => e.target.setSelectionRange(0, e.target.value.length));
  }

  (async function start() {
    try {
      const info = await (await api('/api/v1/info')).json();
      $('device').textContent = 'Terhubung ke ' + info.name;
      const base = info.shortcut_url || location.origin;
      $('shortcut-url').value = base + '/api/v1/upload';
      $('shortcut-auth').value = authHeader;
      $('app').hidden = false;
      loadOutbox();
    } catch (e) {
      $('device').textContent = '';
      showError(e.message);
      if (!localStorage.getItem(TOKEN_KEY)) $('no-token').hidden = false;
    }
  })();
})();
