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
    // Never through the browser's cache: it would make a request wait for an
    // identical one that is still open, such as another tab's wait for news.
    const res = await fetch(path, Object.assign({ cache: 'no-store' }, opts, { headers }));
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

  function listItem(listId, name) {
    const li = document.createElement('li');
    const title = document.createElement('span');
    title.className = 'name';
    title.textContent = name;
    const status = document.createElement('span');
    status.className = 'muted';
    li.append(title, status);
    $(listId).prepend(li);
    return { li, title, status };
  }

  // ---- uploads -----------------------------------------------------------
  //
  // Files go to the PC in pieces (`/api/v2/uploads`). When the connection
  // drops (screen locked, Safari in the background, Wi-Fi roaming), the page
  // asks the PC how much it has and carries on from there.
  //
  // When the page itself goes away (reloaded, or thrown out of memory by
  // iOS), the browser forgets which files were picked. Whatever had not
  // arrived in full by then is listed when the page is opened again, and
  // goes on where it stopped as soon as the same file is picked again.

  const UPLOADS_KEY = 'quickdrop-uploads';
  const PARALLEL = 2;
  const RETRY_DELAYS = [1000, 2000, 4000, 8000, 8000];
  // A chunk that makes no progress for this long is abandoned and resumed.
  const STALL_MS = 45000;
  const BIG_FILE = 50 * 1024 * 1024;
  // How much is read at a time to compare a file with what the PC has.
  const CHECK_PIECE = 4 * 1024 * 1024;
  // How long a file the PC was never told about stays listed. The PC keeps
  // unfinished uploads just as long.
  const REMEMBER_MS = 24 * 60 * 60 * 1000;

  // Picked files that have not arrived in full: {key: {id, name, size, at}}.
  // `id` is the PC's, or null as long as it does not know about the file.
  function rememberedUploads() {
    try { return JSON.parse(localStorage.getItem(UPLOADS_KEY)) || {}; } catch (_) { return {}; }
  }

  // Reads the list again for every change: another tab may have changed it.
  function changeRemembered(change) {
    const known = rememberedUploads();
    change(known);
    try { localStorage.setItem(UPLOADS_KEY, JSON.stringify(known)); } catch (_) { /* storage full */ }
  }

  function remember(someJobs) {
    changeRemembered((known) => {
      for (const job of someJobs) {
        known[job.key] = { id: job.id, name: job.name, size: job.file.size, at: Date.now() };
      }
    });
  }

  function forget(key) {
    changeRemembered((known) => { delete known[key]; });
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

  // Tells the PC to delete what it has of an upload. Best effort: an upload
  // nobody continues expires there anyway.
  function abandon(id) {
    fetch('/api/v2/uploads/' + id, { method: 'DELETE', headers: { Authorization: authHeader } })
      .catch(() => {});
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

  function showNote(job, text) {
    job.note.textContent = text;
    job.note.hidden = false;
  }

  function endJob(job, className, text) {
    job.finished = true;
    inUse.delete(job.key);
    // What the PC already has is still of use when the file is picked again.
    if (className === 'ok' || !job.id) forget(job.key);
    else showStopped(job.key, job.name, job.file.size, job.offset);
    job.bar.remove();
    job.cancelButton.remove();
    job.retryButton.remove();
    job.status.textContent = text;
    job.li.classList.add(className);
    updateHint();
    updateStopped();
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

  const CRC_TABLE = new Int32Array(256).map((_, n) => {
    let value = n;
    for (let bit = 0; bit < 8; bit += 1) value = (value & 1 ? 0xEDB88320 : 0) ^ (value >>> 1);
    return value;
  });

  function updateCrc(crc, bytes) {
    for (let i = 0; i < bytes.length; i += 1) crc = CRC_TABLE[(crc ^ bytes[i]) & 255] ^ (crc >>> 8);
    return crc;
  }

  // Whether the job's file begins with the `length` bytes that have the
  // CRC-32 `expected`. (crypto.subtle is not available over plain HTTP.)
  async function beginsWith(job, length, expected) {
    let crc = -1;
    for (let from = 0; from < length; from += CHECK_PIECE) {
      job.status.textContent = 'Memeriksa file… ' + Math.floor(100 * from / length) + '%';
      const piece = job.file.slice(from, Math.min(from + CHECK_PIECE, length));
      crc = updateCrc(crc, new Uint8Array(await piece.arrayBuffer()));
      if (job.cancelled) return false;
    }
    return ~crc >>> 0 === expected;
  }

  // Lets `job` go on with the upload remembered as `key`, which stopped
  // earlier, if its file is the same one. The content decides, not the name
  // or date: iOS may change those each time a video is picked. Returns true
  // if the job goes on with it, false if not, or the answer of the request
  // that failed.
  async function continueStopped(job, key, entry) {
    let seen = { status: 404, body: null };
    if (entry.id) seen = await uploadRequest(job, 'GET', '/api/v2/uploads/' + entry.id);
    if (seen.status !== 404 && !(seen.status === 200 && seen.body)) return seen;
    const has = seen.body && seen.status === 200 ? seen.body.offset : 0;
    if (has === 0) {
      // Nothing of it is on the PC: the file just picked takes its place.
      if (seen.status === 200) abandon(entry.id);
      forget(key);
      return false;
    }
    const same = await beginsWith(job, has, seen.body.crc32);
    if (job.cancelled) return false;
    if (!same) {
      showNote(job, 'Isi file ini berbeda dari yang terputus, jadi dikirim dari awal.');
      return false;
    }
    forget(job.key);
    inUse.delete(job.key);
    job.key = key;
    job.id = entry.id;
    job.offset = has;
    // The PC saves it under the name it was first sent with.
    job.name = entry.name;
    job.title.textContent = entry.name;
    if (seen.body.done) {
      endJob(job, 'ok', 'terkirim');
      return false;
    }
    showNote(job, 'Dilanjutkan dari ' + formatSize(has) + '.');
    return true;
  }

  // Finds out where to start: goes on with an upload that stopped earlier,
  // or announces a new one. Returns true to go on, false when the job has
  // ended, or the answer of the request that failed.
  async function begin(job) {
    // One with the same name is the likeliest, so it comes first.
    const stopped = Object.entries(rememberedUploads())
      .filter(([, entry]) => entry.size === job.file.size)
      .sort(([, a], [, b]) => (b.name === job.name) - (a.name === job.name));
    for (const [key, entry] of stopped) {
      if (inUse.has(key) || !rememberedUploads()[key]) continue;
      inUse.add(key);
      updateStopped();
      let outcome;
      try {
        outcome = await continueStopped(job, key, entry);
      } finally {
        if (job.key !== key) inUse.delete(key);
        updateStopped();
      }
      if (job.cancelled || job.finished) return false;
      if (outcome !== false) return outcome;
    }
    const created = await uploadRequest(
      job, 'POST', '/api/v2/uploads', { 'Content-Type': 'application/json' },
      JSON.stringify({
        name: job.name,
        size: job.file.size,
        modified: job.file.lastModified || undefined,
      }));
    if (created.status === 201 && created.body) {
      job.id = created.body.id;
      job.offset = created.body.offset || 0;
      job.chunk = created.body.chunk_size || job.chunk;
      remember([job]);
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

  // The PC no longer knows this upload: it expired, or the PC was restarted
  // after the last piece. The file is sent again from the start; one that
  // the PC already has is recognized there and not saved twice.
  function startOver(job) {
    job.id = null;
    job.offset = 0;
    job.note.hidden = true;
    remember([job]);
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
        if (sent.status === 404) startOver(job);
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
        await waitForRetry(job, 'gagal: ' + errorMessage(failed.body, 'PC tidak bisa dihubungi'));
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
            endJob(job, 'ok', 'terkirim');
            return;
          }
        } else if (seen.status === 404) {
          startOver(job);
        }
      }
    }
  }

  const jobs = [];
  // Keys of the remembered uploads that a job of this page works on.
  const inUse = new Set();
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

  function createJob(file) {
    const name = file.name || 'file';
    const { li, title, status } = listItem('uploads', name);
    const bar = document.createElement('progress');
    bar.max = 1;
    bar.value = 0;
    const note = document.createElement('span');
    note.className = 'muted note';
    note.hidden = true;
    const button = (label) => {
      const element = document.createElement('button');
      element.type = 'button';
      element.className = 'button small';
      element.textContent = label;
      return element;
    };
    const job = {
      file, name, li, title, status, bar, note,
      key: Date.now().toString(36) + '-' + Math.random().toString(36).slice(2),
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
      if (job.id) abandon(job.id);
      job.id = null;
      endJob(job, 'failed', 'dibatalkan');
    });
    status.textContent = formatSize(file.size) + ' · menunggu';
    li.append(bar, note, job.cancelButton, job.retryButton);
    inUse.add(job.key);
    return job;
  }

  $('files').addEventListener('change', (event) => {
    const files = Array.from(event.target.files || []);
    event.target.value = '';
    const added = files.map(createJob);
    remember(added);
    jobs.push(...added);
    updateHint();
    pump();
  });

  // ---- uploads that wait for their file to be picked again -----------------

  // Their rows ({li, status, bar}), by key.
  const stoppedRows = new Map();

  // Lists an unfinished upload, or brings its row up to date. `offset` is how
  // much the PC has, null if it did not say.
  function showStopped(key, name, size, offset) {
    let row = stoppedRows.get(key);
    if (!row) {
      row = listItem('stopped-list', name);
      row.bar = document.createElement('progress');
      row.bar.max = 1;
      row.li.append(row.bar);
      stoppedRows.set(key, row);
    }
    row.bar.hidden = !offset;
    row.bar.value = offset ? offset / size : 0;
    row.status.textContent = offset
      ? formatSize(offset) + ' dari ' + formatSize(size)
      : formatSize(size) + (offset === 0 ? ' · belum terkirim' : '');
    updateStopped();
  }

  // Hides the rows of uploads that a job works on or that are done with, and
  // the whole block when no row is left.
  function updateStopped() {
    const known = rememberedUploads();
    let shown = 0;
    for (const [key, { li }] of stoppedRows) {
      li.hidden = inUse.has(key) || !known[key];
      if (!li.hidden) shown += 1;
    }
    $('stopped').hidden = shown === 0;
    $('stopped-remove').textContent = shown > 1 ? 'Hapus semua' : 'Hapus';
  }

  // Another tab finished or removed one. (Each scan of the QR opens a tab.)
  window.addEventListener('storage', updateStopped);

  // Shows what an earlier visit to this page left unfinished.
  async function listStopped() {
    for (const [key, entry] of Object.entries(rememberedUploads())) {
      const seen = entry.id
        ? await uploadRequest({}, 'GET', '/api/v2/uploads/' + entry.id)
        : null;
      // Its file may have been picked again while the PC was being asked.
      if (inUse.has(key) || !rememberedUploads()[key]) continue;
      const state = seen && seen.status === 200 ? seen.body : null;
      if (state && state.done) {
        // The last piece arrived just before the page went away.
        forget(key);
        const { li, status } = listItem('uploads', entry.name);
        li.classList.add('ok');
        status.textContent = 'terkirim';
      } else if (seen ? seen.status === 404 : !(Date.now() - entry.at < REMEMBER_MS)) {
        // Expired. (Entries of an older version of this page have no `at`.)
        forget(key);
      } else {
        showStopped(key, entry.name, entry.size, state ? state.offset : (seen ? null : 0));
      }
    }
  }

  $('stopped-remove').addEventListener('click', () => {
    const known = rememberedUploads();
    for (const [key, { li }] of stoppedRows) {
      if (li.hidden || !known[key]) continue;
      if (known[key].id) abandon(known[key].id);
      forget(key);
    }
    updateStopped();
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

  // ---- drops from the PC -------------------------------------------------
  //
  // The list keeps itself up to date: each request waits at the PC until
  // something changes (a new drop, one withdrawn, a file fetched) or about
  // half a minute has passed. Nothing is asked while the page is hidden.

  const DROP_STATES = { pending: 'baru', partial: 'sebagian diunduh', done: 'sudah diunduh' };
  const DROP_WAIT = 25;
  // An answer this late means the connection died without saying so.
  const DROP_TIMEOUT_MS = (DROP_WAIT + 15) * 1000;
  // How long to leave the PC alone after it answered "nothing new" at once:
  // it does that when it has no place left to keep this request waiting.
  const DROP_IDLE_MS = 5000;
  // Longest pause between attempts while the PC cannot be reached.
  const DROP_RETRY_MS = 5000;
  let dropsCursor = null;
  let dropsRequest = null;
  let dropsWake = null;

  function downloadLink(url, name, text) {
    const link = document.createElement('a');
    link.href = url;
    link.setAttribute('download', name);
    link.textContent = text;
    return link;
  }

  function dropsNote(text) {
    const note = document.createElement('p');
    note.className = 'muted';
    note.textContent = text;
    $('outbox').replaceChildren(note);
  }

  function renderDrops(drops) {
    if (drops.length === 0) {
      dropsNote('Belum ada kiriman dari PC. Kiriman baru muncul sendiri di sini.');
      return;
    }
    const groups = drops.map((drop) => {
      const group = document.createElement('div');
      group.className = 'drop' + (drop.state === 'done' ? ' done' : '');
      if (drop.items.length > 1) {
        const head = document.createElement('div');
        head.className = 'drop-head';
        const title = document.createElement('span');
        title.textContent = drop.items.length + ' file · ' + formatSize(drop.size);
        const state = document.createElement('span');
        state.className = 'muted';
        state.textContent = DROP_STATES[drop.state] || '';
        head.append(title, state);
        group.append(head);
      }
      const list = document.createElement('ul');
      list.className = 'list';
      for (const item of drop.items) {
        const li = document.createElement('li');
        if (item.fetched) li.className = 'ok';
        const size = document.createElement('span');
        size.className = 'muted';
        size.textContent = formatSize(item.size) + (item.fetched ? ' · sudah diunduh' : '');
        li.append(downloadLink(item.url, item.name, item.name), size);
        list.append(li);
      }
      group.append(list);
      if (drop.zip_url) {
        const zip = downloadLink(drop.zip_url, 'kiriman-' + drop.id + '.zip', 'Unduh semua (.zip)');
        zip.className = 'button small';
        group.append(zip);
      }
      return group;
    });
    $('outbox').replaceChildren(...groups);
  }

  async function watchDrops() {
    let failures = 0;
    for (;;) {
      // While hidden this only returns once the page is shown again.
      if (document.hidden) { await pause(0); continue; }
      const request = new AbortController();
      let timedOut = false;
      const watchdog = setTimeout(() => { timedOut = true; request.abort(); }, DROP_TIMEOUT_MS);
      dropsRequest = request;
      let stale = false;
      let idle = false;
      const asked = Date.now();
      try {
        const news = dropsCursor === null ? '' : '&wait=' + DROP_WAIT + '&since=' + dropsCursor;
        const res = await api('/api/v2/drops?state=all' + news, { signal: request.signal });
        const data = await res.json();
        idle = dropsCursor !== null && data.cursor === dropsCursor && Date.now() - asked < DROP_IDLE_MS;
        dropsCursor = data.cursor;
        renderDrops(data.drops);
        failures = 0;
      } catch (e) {
        // The token is gone: asking again cannot help.
        if (!localStorage.getItem(TOKEN_KEY)) { showError(e.message); return; }
        // Stopped on purpose: the page was hidden, or a reload was asked for.
        stale = request.signal.aborted && !timedOut;
        if (!stale) {
          failures += 1;
          if (dropsCursor === null || failures > 1) dropsNote('PC tidak bisa dihubungi. Mencoba lagi…');
          dropsCursor = null;
        }
      } finally {
        clearTimeout(watchdog);
        dropsRequest = null;
      }
      if (idle || (failures > 0 && !stale)) {
        const delay = idle ? DROP_IDLE_MS : Math.min(1000 * Math.pow(2, failures - 1), DROP_RETRY_MS);
        await Promise.race([pause(delay), new Promise((resolve) => { dropsWake = resolve; })]);
        dropsWake = null;
      }
    }
  }

  document.addEventListener('visibilitychange', () => {
    if (document.hidden && dropsRequest) dropsRequest.abort();
  });

  // Asks afresh right now, whatever the loop was doing.
  $('refresh').addEventListener('click', () => {
    dropsCursor = null;
    if (dropsRequest) dropsRequest.abort();
    if (dropsWake) dropsWake();
  });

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
      watchDrops();
      listStopped();
    } catch (e) {
      $('device').textContent = '';
      showError(e.message);
      if (!localStorage.getItem(TOKEN_KEY)) $('no-token').hidden = false;
    }
  })();
})();
