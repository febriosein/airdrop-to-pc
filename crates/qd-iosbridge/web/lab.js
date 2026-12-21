'use strict';

// QuickDrop lab page: runs the iOS spikes from docs/rencana-ios.md §16 and
// reports the results to the PC. Experimental; not the product page.
// All server-provided text is inserted with textContent (never innerHTML).

(function () {
  const TOKEN_KEY = 'quickdrop-token';
  const MARK_KEY = 'quickdrop-lab-mark';
  const $ = (id) => document.getElementById(id);

  const query = new URLSearchParams(location.search);
  const fragment = new URLSearchParams(location.hash.slice(1));
  if (fragment.get('t')) {
    localStorage.setItem(TOKEN_KEY, fragment.get('t'));
    history.replaceState(null, '', location.pathname + location.search);
  }
  window.addEventListener('hashchange', () => {
    if (new URLSearchParams(location.hash.slice(1)).get('t')) location.reload();
  });

  const token = localStorage.getItem(TOKEN_KEY);
  const urlKey = query.get('k');
  const homeMode = query.get('home');
  const standalone = navigator.standalone === true ||
    !!(window.matchMedia && window.matchMedia('(display-mode: standalone)').matches);
  let sent = 0;

  const yesNo = (value) => (value ? 'ya' : 'tidak');
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

  function showError(message) {
    $('error').textContent = message;
    $('error').hidden = !message;
  }

  function formatSize(bytes) {
    const units = ['B', 'KB', 'MB', 'GB'];
    let value = bytes;
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
    return (unit === 0 ? Math.round(value) : value.toFixed(1)) + ' ' + units[unit];
  }

  // In lab mode the server also accepts the lab cookie or ?k= instead of the
  // bearer token, so a page without localStorage can still talk to it.
  function withKey(path) {
    if (!urlKey) return path;
    return path + (path.indexOf('?') >= 0 ? '&' : '?') + 'k=' + encodeURIComponent(urlKey);
  }

  function authHeaders(extra) {
    const headers = Object.assign({}, extra || {});
    if (token) headers.Authorization = 'Bearer ' + token;
    return headers;
  }

  async function api(path, options) {
    const opts = options || {};
    const res = await fetch(withKey(path), Object.assign({}, opts, { headers: authHeaders(opts.headers) }));
    if (!res.ok) {
      let message = res.status + ' ' + res.statusText;
      try { message = (await res.json()).error || message; } catch (_) { /* not JSON */ }
      const error = new Error(message);
      error.status = res.status;
      throw error;
    }
    return res;
  }

  async function report(kind, summary, data) {
    try {
      await api('/lab/report', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ kind: kind, summary: summary, data: data || {} }),
      });
      sent += 1;
      $('sent').textContent = sent + ' hasil terkirim ke PC.';
    } catch (e) {
      showError('Gagal mengirim hasil: ' + e.message);
    }
  }

  function addFact(list, label, value) {
    const dt = document.createElement('dt');
    dt.textContent = label;
    const dd = document.createElement('dd');
    dd.textContent = value;
    list.append(dt, dd);
  }

  async function whoAmI() {
    try {
      return await (await fetch(withKey('/lab/whoami'), { headers: authHeaders() })).json();
    } catch (_) {
      return { cookie: false, key: false };
    }
  }

  // ---- Home Screen probe (opened with ?home=A or ?home=B) ----------------

  async function runHomeProbe() {
    $('status').textContent = 'Uji Layar Utama, varian ' + homeMode;
    const who = await whoAmI();
    const facts = {
      mode: homeMode,
      standalone: standalone,
      local_token: !!token,
      local_mark: localStorage.getItem(MARK_KEY) !== null,
    };
    try {
      await fetch(withKey('/lab/home-probe'), {
        method: 'POST',
        headers: authHeaders({ 'Content-Type': 'application/json' }),
        body: JSON.stringify(facts),
      });
    } catch (e) {
      showError('Hasil tidak terkirim ke PC: ' + e.message);
    }

    const signedIn = who.cookie || who.key || !!token;
    let verdict = signedIn ? 'Tetap masuk ✓' : 'Tidak masuk ✗';
    if (!standalone) {
      verdict = 'Halaman ini masih di Safari. Ketuk Bagikan → Tambah ke Layar Utama, lalu buka dari ikonnya.';
    }
    $('home-verdict').textContent = verdict;
    const list = $('home-facts');
    addFact(list, 'Dibuka sebagai web app', yesNo(standalone));
    addFact(list, 'Cookie ikut', yesNo(who.cookie));
    addFact(list, 'Kredensial di URL ikut', yesNo(who.key));
    addFact(list, 'Token localStorage ikut', yesNo(facts.local_token));
    addFact(list, 'Penanda localStorage ikut', yesNo(facts.local_mark));
    $('home-result').hidden = false;
  }

  // ---- 1. Environment -----------------------------------------------------

  function renderEnvironment(who) {
    const features = {
      'Web Share': typeof navigator.share === 'function',
      'Web Share (file)': typeof navigator.canShare === 'function',
      'Wake Lock': 'wakeLock' in navigator,
      'Service worker': 'serviceWorker' in navigator,
      'Clipboard API': !!(navigator.clipboard && navigator.clipboard.writeText),
      'WebCrypto': !!(window.crypto && window.crypto.subtle),
    };
    const secure = window.isSecureContext === true;
    const viaLocal = location.hostname.endsWith('.local');
    const list = $('env');
    addFact(list, 'Alamat yang dipakai', location.host + (viaLocal ? ' (.local berfungsi)' : ''));
    addFact(list, 'Konteks aman (HTTPS)', yesNo(secure));
    addFact(list, 'Dibuka sebagai web app', yesNo(standalone));
    addFact(list, 'Cookie lab terkirim', yesNo(who.cookie));
    const available = [];
    Object.keys(features).forEach((name) => {
      addFact(list, name, features[name] ? 'tersedia' : 'tidak tersedia');
      if (features[name]) available.push(name);
    });
    addFact(list, 'Browser', navigator.userAgent);

    const summary = 'host ' + location.host + (viaLocal ? ' (.local berfungsi di Safari)' : '') +
      ', HTTPS=' + yesNo(secure) + ', web app=' + yesNo(standalone) +
      ', fitur: ' + (available.join(', ') || 'tidak ada');
    report('env', summary, {
      host: location.host,
      via_local: viaLocal,
      secure: secure,
      standalone: standalone,
      cookie: !!who.cookie,
      features: features,
      user_agent: navigator.userAgent,
    });
  }

  // ---- 2, 3, 7. Links -----------------------------------------------------

  function renderLinks(info, key) {
    const ipBase = (info.ip_urls && info.ip_urls[0]) || location.origin;
    const localBase = info.shortcut_url;
    const encodedKey = encodeURIComponent(key);

    if (localBase) {
      $('local-link').href = token
        ? localBase + '/lab#t=' + encodeURIComponent(token)
        : localBase + '/lab?k=' + encodedKey;
      $('local-note').textContent = localBase;
    } else {
      $('local-link').hidden = true;
      $('local-note').textContent = 'Nama .local dimatikan di PC (--no-mdns).';
    }

    $('home-b').href = '/lab?home=B&k=' + encodedKey;

    const echo = (base, via) => base + '/lab/echo?k=' + encodedKey + '&via=' + via;
    const deepLink = (url) => 'shortcuts://run-shortcut?name=' + encodeURIComponent('QD Lab') +
      '&input=text&text=' + encodeURIComponent(url);
    $('deeplink-ip').href = deepLink(echo(ipBase, 'pintasan-ip'));
    if (localBase) {
      $('deeplink-local').href = deepLink(echo(localBase, 'pintasan-local'));
    } else {
      $('deeplink-local').hidden = true;
    }

    $('upload-url').value = ipBase + '/api/v1/upload?k=' + key;
    $('outbox-url').value = ipBase + '/api/v1/outbox?k=' + key;
    ['upload-url', 'outbox-url'].forEach((id) => {
      $(id).addEventListener('focus', (e) => e.target.setSelectionRange(0, e.target.value.length));
    });
  }

  // ---- 4. Chunked, resumable upload ---------------------------------------

  function logLine(text) {
    const log = $('chunk-log');
    log.hidden = false;
    log.textContent += '[' + new Date().toLocaleTimeString() + '] ' + text + '\n';
    log.scrollTop = log.scrollHeight;
  }

  function waitVisible() {
    if (!document.hidden) return Promise.resolve();
    return new Promise((resolve) => {
      const onChange = () => {
        if (!document.hidden) {
          document.removeEventListener('visibilitychange', onChange);
          resolve();
        }
      };
      document.addEventListener('visibilitychange', onChange);
    });
  }

  // Asks the PC how much it has. null = the session is gone.
  async function currentOffset(id) {
    for (let attempt = 0; attempt < 30; attempt += 1) {
      await waitVisible();
      try {
        const res = await fetch(withKey('/lab/uploads/' + id), { method: 'HEAD', headers: authHeaders() });
        if (res.status === 200) return Number(res.headers.get('Upload-Offset'));
        if (res.status === 404) return null;
        // 423: the PC is still writing the interrupted chunk.
      } catch (_) { /* network not back yet */ }
      await sleep(500 + attempt * 100);
    }
    return null;
  }

  async function chunkUpload(file, chunkSize) {
    const stats = {
      name: file.name,
      size: file.size,
      chunk_size: chunkSize,
      chunks: 0,
      retries: 0,
      hidden_count: 0,
      hidden_seconds: 0,
      errors: [],
      completed: false,
    };
    let hiddenAt = null;
    const onVisibility = () => {
      if (document.hidden) {
        hiddenAt = performance.now();
        stats.hidden_count += 1;
        logLine('halaman tersembunyi (layar terkunci atau pindah aplikasi)');
      } else {
        if (hiddenAt !== null) {
          stats.hidden_seconds += (performance.now() - hiddenAt) / 1000;
          hiddenAt = null;
        }
        logLine('halaman terlihat lagi');
      }
    };
    document.addEventListener('visibilitychange', onVisibility);
    const progress = $('chunk-progress');
    progress.hidden = false;
    progress.value = 0;
    const started = performance.now();

    try {
      const created = await (await api('/lab/uploads', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ name: file.name || 'file', size: file.size }),
      })).json();
      logLine('mulai: ' + file.name + ' (' + formatSize(file.size) + '), chunk ' + formatSize(chunkSize));

      let offset = 0;
      let failures = 0;
      for (;;) {
        const end = Math.min(offset + chunkSize, file.size);
        let res = null;
        try {
          res = await fetch(withKey('/lab/uploads/' + created.id), {
            method: 'PATCH',
            headers: authHeaders({
              'Upload-Offset': String(offset),
              'Content-Type': 'application/offset+octet-stream',
            }),
            body: file.slice(offset, end),
          });
        } catch (e) {
          stats.errors.push(String((e && e.message) || e));
        }
        if (res && res.status === 200) {
          stats.chunks += 1;
          stats.completed = true;
          progress.value = 1;
          break;
        }
        if (res && res.status === 204) {
          offset = Number(res.headers.get('Upload-Offset'));
          stats.chunks += 1;
          failures = 0;
          progress.value = file.size ? offset / file.size : 1;
          continue;
        }
        if (res && res.status === 409) {
          offset = Number(res.headers.get('Upload-Offset'));
          logLine('offset disesuaikan ke ' + formatSize(offset));
          continue;
        }

        failures += 1;
        stats.retries += 1;
        logLine('chunk gagal (' + (res ? 'HTTP ' + res.status : 'jaringan') + '), mencoba melanjutkan…');
        if (failures > 10) throw new Error('terlalu banyak kegagalan beruntun');
        await sleep(Math.min(500 * Math.pow(2, failures - 1), 8000));
        const resumed = await currentOffset(created.id);
        if (resumed === null) throw new Error('sesi unggah hilang di PC');
        logLine('lanjut dari ' + formatSize(resumed));
        offset = resumed;
      }
    } catch (e) {
      stats.errors.push(String(e.message || e));
      logLine('GAGAL: ' + e.message);
    } finally {
      document.removeEventListener('visibilitychange', onVisibility);
    }

    stats.seconds = (performance.now() - started) / 1000;
    const active = Math.max(stats.seconds - stats.hidden_seconds, 0.001);
    stats.mb_per_s_active = file.size / active / 1048576;
    const summary = (stats.completed ? 'SELESAI' : 'GAGAL') + ': ' + file.name + ', ' +
      formatSize(file.size) + ' dalam ' + stats.seconds.toFixed(1) + ' dtk (' +
      stats.mb_per_s_active.toFixed(1) + ' MB/s saat aktif), ' + stats.chunks + ' chunk, ' +
      stats.retries + ' kali lanjut, ' + stats.hidden_count + ' kali tersembunyi (' +
      stats.hidden_seconds.toFixed(0) + ' dtk)';
    logLine(summary);
    await report('chunk-upload', summary, stats);
  }

  $('chunk-file').addEventListener('change', async (event) => {
    const file = (event.target.files || [])[0];
    event.target.value = '';
    if (!file) return;
    $('chunk-pick').hidden = true;
    try {
      await chunkUpload(file, Number($('chunk-size').value));
    } finally {
      $('chunk-pick').hidden = false;
    }
    loadReceived();
    loadOutbox();
  });

  // ---- 5. Formats that arrive ---------------------------------------------

  $('plain-files').addEventListener('change', async (event) => {
    const files = Array.from(event.target.files || []);
    event.target.value = '';
    let ok = 0;
    for (const file of files) {
      $('plain-status').textContent = 'Mengunggah ' + file.name + '…';
      try {
        await api('/api/v1/upload/' + encodeURIComponent(file.name || 'file'), { method: 'PUT', body: file });
        ok += 1;
      } catch (e) {
        showError(file.name + ': ' + e.message);
      }
    }
    $('plain-status').textContent = ok + ' dari ' + files.length + ' file terunggah.';
    loadReceived();
    loadOutbox();
  });

  function clientName(userAgent) {
    if (/Shortcuts|BackgroundShortcutRunner/i.test(userAgent)) return 'Pintasan';
    if (/Safari/i.test(userAgent) && !/Chrome|Chromium|Edg/i.test(userAgent)) return 'Safari';
    if (!userAgent) return '?';
    return 'browser lain';
  }

  async function loadReceived() {
    const body = $('received').querySelector('tbody');
    try {
      const data = await (await api('/lab/received')).json();
      body.replaceChildren();
      data.files.slice().reverse().forEach((file) => {
        const row = document.createElement('tr');
        const cells = [
          file.name,
          formatSize(file.bytes),
          file.format + (file.detail ? ' · ' + file.detail : ''),
          file.via + ' · ' + clientName(file.user_agent),
        ];
        cells.forEach((text) => {
          const cell = document.createElement('td');
          cell.textContent = text;
          row.append(cell);
        });
        body.append(row);
      });
    } catch (e) {
      showError(e.message);
    }
  }

  $('refresh-received').addEventListener('click', loadReceived);

  // ---- 6. From the PC -----------------------------------------------------

  function mediaKind(name) {
    const ext = name.split('.').pop().toLowerCase();
    if (['mp4', 'mov', 'm4v'].indexOf(ext) >= 0) return 'video';
    if (['jpg', 'jpeg', 'png', 'gif', 'heic', 'heif', 'webp'].indexOf(ext) >= 0) return 'image';
    return null;
  }

  function showPreview(file, kind) {
    const box = $('preview');
    box.replaceChildren();
    const caption = document.createElement('p');
    caption.className = 'muted';

    if (kind === 'image') {
      const image = document.createElement('img');
      image.alt = file.name;
      image.src = file.url;
      caption.textContent = 'Tekan-lama gambar → "Simpan ke Foto". Catat hasilnya di bagian 8.';
      image.addEventListener('error', () => { caption.textContent = 'Gambar tidak bisa ditampilkan.'; });
      box.append(image, caption);
      return;
    }

    const video = document.createElement('video');
    video.controls = true;
    video.playsInline = true;
    video.preload = 'metadata';
    let reported = false;
    const finish = (ok, detail) => {
      if (reported) return;
      reported = true;
      caption.textContent = file.name + ': ' + detail;
      report('video', file.name + ': ' + detail, {
        name: file.name,
        ok: ok,
        detail: detail,
        duration: isFinite(video.duration) ? video.duration : null,
      });
    };
    video.addEventListener('loadedmetadata', () => {
      if (!reported) caption.textContent = 'Metadata terbaca (durasi ' + Math.round(video.duration) + ' dtk). Ketuk putar.';
    });
    video.addEventListener('playing', () => finish(true, 'bisa diputar'));
    video.addEventListener('error', () => {
      finish(false, 'gagal diputar (kode ' + (video.error ? video.error.code : '?') + ')');
    });
    caption.textContent = 'Memuat…';
    video.src = file.url;
    box.append(video, caption);
  }

  async function loadOutbox() {
    const list = $('outbox');
    try {
      const data = await (await api('/api/v1/outbox')).json();
      list.replaceChildren();
      if (data.files.length === 0) {
        const empty = document.createElement('li');
        empty.className = 'muted';
        empty.textContent = 'Belum ada file. Unggah dulu di bagian 4 atau 5.';
        list.append(empty);
        return;
      }
      data.files.forEach((file) => {
        const item = document.createElement('li');
        const link = document.createElement('a');
        link.href = file.url;
        link.setAttribute('download', file.name);
        link.textContent = file.name;
        const size = document.createElement('span');
        size.className = 'muted';
        size.textContent = formatSize(file.size);
        item.append(link, size);
        const kind = mediaKind(file.name);
        if (kind) {
          const button = document.createElement('button');
          button.type = 'button';
          button.className = 'button small';
          button.textContent = kind === 'video' ? 'Uji putar' : 'Tampilkan';
          button.addEventListener('click', () => showPreview(file, kind));
          item.append(button);
        }
        list.append(item);
      });
    } catch (e) {
      showError(e.message);
    }
  }

  $('refresh-outbox').addEventListener('click', loadOutbox);

  // ---- 8. Manual checklist ------------------------------------------------

  const MANUAL = [
    ['S0.2a', 'Pintasan "Kirim ke PC" dari Lembar Bagikan: 1 foto terkirim'],
    ['S0.2b', 'Pintasan "Kirim ke PC": video 1 GB atau lebih terkirim'],
    ['S0.2c', 'Pintasan dengan header Authorization (bukan ?k=) berfungsi'],
    ['S1.2a', 'Pintasan "Ambil dari PC": foto masuk ke aplikasi Foto'],
    ['S1.2b', 'Pintasan "Ambil dari PC": video besar masuk ke aplikasi Foto'],
    ['S1.4', 'Tekan-lama gambar di bagian 6 → "Simpan ke Foto" berfungsi'],
    ['S1.5', 'Pintasan tetap mengunggah saat layar dikunci'],
    ['S1.7a', 'Tombol Tindakan menjalankan Pintasan'],
    ['S1.7b', 'Ketuk Belakang menjalankan Pintasan'],
    ['S1.7c', 'Kontrol di Pusat Kontrol menjalankan Pintasan'],
    ['S1.7d', 'Otomasi Wi-Fi berjalan tanpa konfirmasi ("Jalankan Segera")'],
    ['S1.8', 'Dialog izin Jaringan Lokal muncul (catat: di Safari atau Pintasan)'],
    ['S1.10', 'Aplikasi File → Sambungkan ke Server (SMB) ke folder bersama PC'],
    ['S1.11', 'LocalSend di iPhone menerima kiriman dari PC'],
    ['S0.7', 'Hotspot dari PC: iPhone bergabung lewat QR dan lab terbuka'],
  ];

  function renderManual() {
    const box = $('manual');
    MANUAL.forEach((entry) => {
      const id = entry[0];
      const label = entry[1];
      const row = document.createElement('div');
      row.className = 'manual-row';
      const title = document.createElement('p');
      title.textContent = id + ' — ' + label;
      const note = document.createElement('input');
      note.type = 'text';
      note.placeholder = 'Catatan (opsional)';
      note.setAttribute('aria-label', 'Catatan untuk ' + id);
      const result = document.createElement('span');
      result.className = 'muted';
      row.append(title, note);
      ['Berhasil', 'Gagal', 'Lewati'].forEach((choice) => {
        const button = document.createElement('button');
        button.type = 'button';
        button.className = 'button small';
        button.textContent = choice;
        button.addEventListener('click', () => {
          const text = note.value.trim();
          result.textContent = ' tercatat: ' + choice;
          report('manual', id + ': ' + choice + (text ? ' — ' + text : ''), {
            id: id,
            label: label,
            result: choice,
            note: text,
          });
        });
        row.append(button);
      });
      row.append(result);
      box.append(row);
    });
  }

  // ---- start --------------------------------------------------------------

  (async function start() {
    if (homeMode) {
      await runHomeProbe();
      return;
    }
    if (!token && !urlKey) {
      $('status').textContent = 'Belum terhubung. Pindai QR lab di PC dengan Kamera.';
      return;
    }
    let info;
    let setup;
    try {
      info = await (await api('/api/v1/info')).json();
      setup = await (await api('/lab/setup', { method: 'POST' })).json();
    } catch (e) {
      $('status').textContent = '';
      if (e.status === 401) localStorage.removeItem(TOKEN_KEY);
      showError(e.status === 404 ? 'Mode lab tidak aktif di PC. Jalankan: qd bridge --lab' : e.message);
      return;
    }
    localStorage.setItem(MARK_KEY, String(Date.now()));
    const who = await whoAmI();
    $('status').textContent = 'Terhubung ke ' + info.name;
    $('lab').hidden = false;
    renderEnvironment(who);
    renderLinks(info, setup.key);
    renderManual();
    loadReceived();
    loadOutbox();
  })();
})();
