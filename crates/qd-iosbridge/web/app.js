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
      try { message = errorMessage(await res.json(), message); } catch (_) { /* not JSON */ }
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

  // ---- uploads -----------------------------------------------------------
  //
  // Files go to the PC in pieces (`/api/v2/uploads`). When the connection
  // drops (screen locked, Safari in the background, Wi-Fi roaming), the page
  // asks the PC how much it has and carries on from there.

  const UPLOADS_KEY = 'quickdrop-uploads';
  const PARALLEL = 2;
  const RETRY_DELAYS = [1000, 2000, 4000, 8000, 8000];
  // A chunk that makes no progress for this long is abandoned and resumed.
  const STALL_MS = 45000;
  const BIG_FILE = 50 * 1024 * 1024;

  // Uploads this browser started and did not finish, so that picking the
  // same file again after a reload continues instead of starting over.
  function rememberedUploads() {
    try { return JSON.parse(localStorage.getItem(UPLOADS_KEY)) || {}; } catch (_) { return {}; }
  }

  function remember(key, id) {
    const known = rememberedUploads();
    if (id) known[key] = id; else delete known[key];
    const keys = Object.keys(known);
    while (keys.length > 50) delete known[keys.shift()];
    try { localStorage.setItem(UPLOADS_KEY, JSON.stringify(known)); } catch (_) { /* storage full */ }
  }

  function errorMessage(body, fallback) {
    const error = body && body.error;
    if (error && typeof error === 'object') return error.message || fallback;
    return error || fallback;
  }

  // Resolves after `ms`, or as soon as the page is shown again or the network
  // returns. While the page is hidden it only waits for those.
  function pause(ms) {
    return new Promise((resolve) => {
      let timer = null;
      const done = () => {
        clearTimeout(timer);
        document.removeEventListener('visibilitychange', onVisible);
        window.removeEventListener('online', done);
        resolve();
      };
      const onVisible = () => { if (!document.hidden) done(); };
      document.addEventListener('visibilitychange', onVisible);
      window.addEventListener('online', done);
      if (!document.hidden) timer = setTimeout(done, ms);
    });
  }

  // One request about an upload. Resolves to {status, body, offset}; status 0
  // means the PC could not be reached.
  function uploadRequest(job, method, path, headers, body, onProgress) {
    return new Promise((resolve) => {
      const xhr = new XMLHttpRequest();
      let watchdog = null;
      const kick = () => {
        clearTimeout(watchdog);
        watchdog = setTimeout(() => xhr.abort(), STALL_MS);
      };
      const finish = (result) => {
        clearTimeout(watchdog);
        if (job.xhr === xhr) job.xhr = null;
        resolve(result);
      };
      xhr.open(method, path);
      xhr.setRequestHeader('Authorization', authHeader);
      for (const name of Object.keys(headers || {})) xhr.setRequestHeader(name, headers[name]);
      xhr.upload.onprogress = (e) => { kick(); if (onProgress) onProgress(e.loaded); };
      xhr.onload = () => {
        let parsed = null;
        try { parsed = JSON.parse(xhr.responseText); } catch (_) { /* no body */ }
        const offset = Number(xhr.getResponseHeader('Upload-Offset'));
        finish({ status: xhr.status, body: parsed, offset: Number.isFinite(offset) ? offset : null });
      };
      xhr.onerror = xhr.onabort = xhr.ontimeout = () => finish({ status: 0, body: null, offset: null });
      job.xhr = xhr;
      kick();
      xhr.send(body || null);
    });
  }

  function showProgress(job, sent) {
    // A late progress event must not overwrite the final status.
    if (job.finished) return;
    const size = job.file.size;
    job.bar.value = size ? Math.min(sent / size, 1) : 1;
    let text = formatSize(Math.min(sent, size)) + ' / ' + formatSize(size);
    const seconds = (performance.now() - job.started) / 1000;
    const moved = sent - job.startOffset;
    if (seconds > 1 && moved > 0) text += ' · ' + formatSize(moved / seconds) + '/s';
    job.status.textContent = text;
  }

  function endJob(job, className, text) {
    job.finished = true;
    job.bar.remove();
    job.cancelButton.remove();
    job.retryButton.remove();
    job.status.textContent = text;
    job.li.classList.add(className);
    updateHint();
  }

  function updateHint() {
    const busy = jobs.some((job) => !job.finished && job.file.size >= BIG_FILE);
    $('upload-hint').hidden = !busy;
  }

  // Shows "Ulangi" and waits until it is tapped.
  function waitForRetry(job, message) {
    job.status.textContent = message;
    job.li.classList.add('failed');
    job.retryButton.hidden = false;
    return new Promise((resolve) => {
      job.resume = () => {
        job.resume = null;
        job.retryButton.hidden = true;
        job.li.classList.remove('failed');
        job.status.textContent = 'Menyambung lagi…';
        resolve();
      };
    });
  }

  // Finds out where to start: continues an upload this browser began
  // earlier, or announces a new one. Returns true to go on, false when the
  // job has ended, or the answer of the request that failed.
  async function begin(job) {
    const known = rememberedUploads()[job.key];
    if (known) {
      const seen = await uploadRequest(job, 'GET', '/api/v2/uploads/' + known);
      if (seen.status === 200 && seen.body && !seen.body.done && seen.body.size === job.file.size) {
        job.id = known;
        job.offset = seen.body.offset;
        return true;
      }
      if (seen.status === 200 && seen.body && seen.body.done) {
        // It arrived in full before the page was closed.
        remember(job.key, null);
        endJob(job, 'ok', 'terkirim');
        return false;
      }
      if (seen.status !== 0) remember(job.key, null);
    }
    const created = await uploadRequest(
      job, 'POST', '/api/v2/uploads', { 'Content-Type': 'application/json' },
      JSON.stringify({
        name: job.file.name || 'file',
        size: job.file.size,
        modified: job.file.lastModified || undefined,
      }));
    if (created.status === 201 && created.body) {
      job.id = created.body.id;
      job.offset = created.body.offset || 0;
      job.chunk = created.body.chunk_size || job.chunk;
      remember(job.key, job.id);
      return true;
    }
    return created;
  }

  // What to do about a failed request: 'retry', or a message that ends the job.
  function verdict(result) {
    if (result.status === 401) {
      localStorage.removeItem(TOKEN_KEY);
      return 'gagal: token ditolak. Pindai ulang QR di PC.';
    }
    if (result.status === 0 || result.status === 423 || result.status === 429 || result.status >= 500) {
      // 507: the PC's disk is full. Waiting will not help.
      if (result.status !== 507) return 'retry';
    }
    return 'gagal: ' + errorMessage(result.body, 'HTTP ' + result.status);
  }

  async function runJob(job) {
    let failures = 0;
    job.started = performance.now();
    while (!job.cancelled) {
      let failed = null;
      if (!job.id) {
        const began = await begin(job);
        if (job.cancelled) return;
        if (began === false) return;
        if (began === true) {
          job.startOffset = job.offset;
          job.started = performance.now();
          showProgress(job, job.offset);
        } else {
          failed = began;
        }
      } else {
        const from = job.offset;
        const piece = job.file.slice(from, Math.min(from + job.chunk, job.file.size));
        const sent = await uploadRequest(
          job, 'PATCH', '/api/v2/uploads/' + job.id,
          { 'Upload-Offset': String(from), 'Content-Type': 'application/octet-stream' },
          piece, (loaded) => showProgress(job, from + loaded));
        if (job.cancelled) return;
        if (sent.status === 200 && sent.body) {
          failures = 0;
          job.offset = sent.body.offset;
          if (sent.body.done) {
            remember(job.key, null);
            const seconds = Math.max((performance.now() - job.started) / 1000, 0.001);
            const file = sent.body.file || {};
            const moved = job.file.size - job.startOffset;
            endJob(job, 'ok', file.duplicate
              ? 'sudah ada di PC'
              : (moved > 0 ? 'terkirim · ' + formatSize(moved / seconds) + '/s' : 'terkirim'));
            return;
          }
          showProgress(job, job.offset);
          continue;
        }
        if (sent.status === 409 && sent.offset !== null) {
          // The PC has a different amount than we thought; go from there.
          job.offset = sent.offset;
          continue;
        }
        if (sent.status === 404) {
          // The PC no longer knows this upload (it expired, or the PC was
          // restarted after the last piece). Start over; a file the PC
          // already has is recognized and not saved twice.
          remember(job.key, null);
          job.id = null;
          job.offset = 0;
        }
        failed = sent.status === 404 ? { status: 0, body: null, offset: null } : sent;
      }
      if (!failed) continue;

      const what = verdict(failed);
      if (what !== 'retry') {
        endJob(job, 'failed', what);
        return;
      }
      if (document.hidden) {
        // In the background nothing is expected to work; do not count it.
        await pause(0);
        failures = 0;
      } else if (failures >= RETRY_DELAYS.length) {
        await waitForRetry(job, 'gagal: PC tidak bisa dihubungi');
        failures = 0;
      } else {
        job.status.textContent = 'Terputus, mencoba lagi…';
        await pause(RETRY_DELAYS[failures]);
        failures += 1;
      }
      if (job.cancelled) return;
      // Ask the PC how much it has before sending anything again.
      if (job.id) {
        const seen = await uploadRequest(job, 'GET', '/api/v2/uploads/' + job.id);
        if (job.cancelled) return;
        if (seen.status === 200 && seen.body) {
          job.offset = seen.body.offset;
          if (seen.body.done) {
            remember(job.key, null);
            endJob(job, 'ok', 'terkirim');
            return;
          }
        } else if (seen.status === 404) {
          remember(job.key, null);
          job.id = null;
          job.offset = 0;
        }
      }
    }
  }

  const jobs = [];
  let running = 0;

  function pump() {
    while (running < PARALLEL) {
      const job = jobs.find((candidate) => !candidate.queued && !candidate.finished);
      if (!job) return;
      job.queued = true;
      running += 1;
      runJob(job).catch((e) => {
        if (!job.finished) endJob(job, 'failed', 'gagal: ' + e.message);
      }).then(() => {
        running -= 1;
        pump();
      });
    }
  }

  function addUpload(file) {
    const { li, status } = listItem('uploads', file.name || 'file');
    const bar = document.createElement('progress');
    bar.max = 1;
    bar.value = 0;
    const button = (label) => {
      const element = document.createElement('button');
      element.type = 'button';
      element.className = 'button small';
      element.textContent = label;
      return element;
    };
    const job = {
      file, li, status, bar,
      key: [file.name, file.size, file.lastModified].join('|'),
      id: null, offset: 0, startOffset: 0, chunk: 8 * 1024 * 1024,
      started: 0, xhr: null, resume: null,
      queued: false, finished: false, cancelled: false,
      cancelButton: button('Batal'),
      retryButton: button('Ulangi'),
    };
    job.retryButton.hidden = true;
    job.retryButton.addEventListener('click', () => { if (job.resume) job.resume(); });
    job.cancelButton.addEventListener('click', () => {
      if (job.finished) return;
      job.cancelled = true;
      if (job.xhr) job.xhr.abort();
      if (job.resume) job.resume();
      if (job.id) {
        remember(job.key, null);
        // Best effort; an upload nobody continues expires on the PC anyway.
        fetch('/api/v2/uploads/' + job.id, { method: 'DELETE', headers: { Authorization: authHeader } })
          .catch(() => {});
      }
      endJob(job, 'failed', 'dibatalkan');
    });
    status.textContent = formatSize(file.size) + ' · menunggu';
    li.append(bar, job.cancelButton, job.retryButton);
    jobs.push(job);
    updateHint();
    pump();
  }

  $('files').addEventListener('change', (event) => {
    const files = Array.from(event.target.files || []);
    event.target.value = '';
    for (const file of files) addUpload(file);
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
