'use strict';

// Lab mode only: `qd bridge --lab` adds this script to the main page. It
// walks the person through the upload test on the phone itself and tells the
// PC what really happened (file picked, page hidden or reloaded, upload
// finished), so the outcome does not depend on notes or memory.
// It only watches the page: app.js runs exactly as it does in the product.

(function () {
  const STATE_KEY = 'quickdrop-lab-guide';
  const QUEUE_KEY = 'quickdrop-lab-queue';
  const TAB_KEY = 'quickdrop-lab-tab';
  const BIG = 100 * 1024 * 1024;
  const LOCK_SECONDS = 10;
  const DROP_SECONDS = 15;
  // The content of a video is compared in at most this many blocks.
  const BLOCKS = 200;

  const token = localStorage.getItem('quickdrop-token');
  const input = document.getElementById('files');
  const uploads = document.getElementById('uploads');
  const stoppedList = document.getElementById('stopped-list');
  const outbox = document.getElementById('outbox');
  if (!token) return;
  const auth = { Authorization: 'Bearer ' + token };

  // ---- memory that survives a reload --------------------------------------

  function read(key, fallback) {
    try { return JSON.parse(localStorage.getItem(key)) || fallback; } catch (_) { return fallback; }
  }

  function write(key, value) {
    try { localStorage.setItem(key, JSON.stringify(value)); } catch (_) { /* storage full */ }
  }

  function fresh() {
    return {
      // pick, lock, early, wait, repick, drop, zip, opened, again, done
      step: 'pick',
      // The video under test: {name, size, modified}, as it was picked first
      // and, after a reload, again.
      file: null, second: null,
      // Sums over the blocks of the first one: {block, list}.
      sums: null,
      // Drops that were listed when it was picked.
      drops: 0,
      // What the page was last doing; tells an orderly reload from a page
      // that iOS threw away.
      openAt: 0, hiddenAt: 0, unloadAt: 0,
      stopped: null,
      result: {},
    };
  }

  const state = Object.assign(fresh(), read(STATE_KEY, {}));

  function save(changes) {
    Object.assign(state, changes);
    write(STATE_KEY, state);
  }

  function learn(facts) {
    save({ result: Object.assign({}, state.result, facts) });
  }

  // ---- reports to the PC --------------------------------------------------
  //
  // Queued in localStorage, so that what happens while the page is being
  // hidden or thrown away still arrives later, with its own time.

  let sending = false;

  async function flush() {
    if (sending) return;
    sending = true;
    try {
      for (;;) {
        const next = read(QUEUE_KEY, [])[0];
        if (!next) break;
        const res = await fetch('/lab/report', {
          method: 'POST',
          keepalive: true,
          headers: Object.assign({ 'Content-Type': 'application/json' }, auth),
          body: JSON.stringify(next),
        });
        if (res.status >= 500) break;
        write(QUEUE_KEY, read(QUEUE_KEY, []).slice(1));
      }
    } catch (_) { /* the PC is out of reach; tried again below */ }
    sending = false;
    if (!document.hidden && read(QUEUE_KEY, []).length > 0) setTimeout(flush, 1500);
  }

  function note(summary, data) {
    const now = new Date();
    const entry = {
      kind: 'panduan',
      summary: now.toLocaleTimeString('en-GB') + ' ' + summary,
      data: Object.assign({ at: now.getTime(), step: state.step }, data || {}),
    };
    write(QUEUE_KEY, read(QUEUE_KEY, []).concat(entry).slice(-200));
    flush();
  }

  window.addEventListener('error', (e) => note('ERROR di halaman: ' + e.message, { source: e.filename, line: e.lineno }));
  window.addEventListener('unhandledrejection', (e) => note('ERROR di halaman: ' + String(e.reason)));

  // ---- helpers ------------------------------------------------------------

  const secondsSince = (time) => Math.round((Date.now() - time) / 1000);
  const yesNo = (value) => (value ? 'sama' : 'BEDA');

  function formatSize(bytes) {
    return bytes < 1048576 ? Math.round(bytes / 1024) + ' KB' : (bytes / 1048576).toFixed(1) + ' MB';
  }

  const picks = () => [state.second, state.file].filter(Boolean);

  // The id of the unfinished upload of the video, from the memory of app.js.
  function uploadId() {
    const known = Object.values(read('quickdrop-uploads', {}));
    for (const { name, size } of picks()) {
      const entry = known.find((one) => one.id && one.name === name && one.size === size);
      if (entry) return entry.id;
    }
    return null;
  }

  async function sumBlocks(file, block) {
    const list = [];
    for (let from = 0; from < file.size; from += block) {
      const bytes = new Uint8Array(await file.slice(from, from + block).arrayBuffer());
      let sum = 0;
      for (let i = 0; i < bytes.length; i += 1) sum = (Math.imul(sum, 31) + bytes[i]) | 0;
      list.push(sum);
    }
    return list;
  }

  // Tells whether iOS handed over the same bytes as the first time and, if
  // not, whether only a corner of the file changed or all of it.
  async function compareContent(file) {
    if (!state.sums) return 'tidak bisa dibandingkan';
    const { block, list } = state.sums;
    const now = await sumBlocks(file, block);
    const blocks = Math.max(list.length, now.length);
    const different = [];
    for (let i = 0; i < blocks; i += 1) if (list[i] !== now[i]) different.push(i + 1);
    if (different.length === 0) return 'sama';
    return 'BEDA di ' + different.length + ' dari ' + blocks + ' blok ' + formatSize(block) +
      ' (blok ' + different.slice(0, 5).join(', ') + (different.length > 5 ? ', …' : '') + ')';
  }

  // ---- what is shown ------------------------------------------------------

  let clickedAt = 0;
  let hint = '';
  // The video is being read to compare it later.
  let reading = false;

  const box = document.createElement('section');
  box.id = 'guide';
  Object.assign(box.style, {
    position: 'sticky', top: '8px', zIndex: '5', borderColor: 'var(--accent)', borderWidth: '2px',
  });
  document.getElementById('app').prepend(box);

  function describe() {
    const stopped = state.stopped ? ', dan unggahannya berhenti di ' + state.stopped : '';
    switch (state.step) {
      case 'pick':
        return [1, clickedAt
          ? 'iPhone sedang menyiapkan videonya. Ini bisa sampai 1 menit. Jangan kunci layar dulu.'
          : 'Ketuk "Pilih foto atau file" di bawah, lalu pilih satu video besar (100 MB atau lebih).'];
      case 'lock':
        return [2, reading
          ? 'Unggahan berjalan. Tunggu sebentar, jangan kunci layar dulu…'
          : 'Unggahan berjalan. Sekarang KUNCI LAYAR, tunggu ±20 detik, lalu buka lagi.'];
      case 'early':
        return [2, 'Unggahannya sudah selesai sebelum layar dikunci. Ulangi dengan video yang lebih besar, atau kunci layarnya lebih cepat.'];
      case 'wait':
        return [2, 'Bagus. Sekarang tunggu sampai unggahannya selesai.'];
      case 'repick':
        return [2, 'Safari memuat ulang halaman ini' + stopped + '. Di kotak "Belum selesai", ketuk "Pilih file yang sama", lalu pilih video yang SAMA sekali lagi.'];
      case 'drop':
        return [3, 'Unggahan selesai ✓ Menunggu videonya muncul sendiri di bagian "Dari PC"…'];
      case 'zip':
        return [3, 'Di bagian "Dari PC", ketuk "Unduh semua (.zip)".'];
      case 'opened':
        return [3, 'Tunggu sampai terunduh, ketuk ikon unduhan di Safari, lalu ketuk nama filenya. Apakah foto di dalamnya bisa dibuka?'];
      case 'again':
        return [4, 'Terakhir: ketuk "Pilih foto atau file" dan pilih video yang sama sekali lagi. Kali ini tidak diunggah, hanya dibandingkan.'];
      default:
        return [4, 'Selesai ✓ Hasilnya sudah ada di PC. Silakan kembali ke PC.'];
    }
  }

  function addButton(label, action) {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'button small';
    button.textContent = label;
    button.addEventListener('click', action);
    box.append(button);
  }

  function render() {
    const [number, text] = describe();
    const title = document.createElement('h2');
    title.textContent = state.step === 'done' ? 'Uji terpandu' : 'Uji terpandu · langkah ' + number + ' dari 4';
    const body = document.createElement('p');
    body.textContent = text;
    box.replaceChildren(title, body);
    if (hint) {
      const extra = document.createElement('p');
      extra.className = 'muted';
      extra.textContent = hint;
      box.append(extra);
    }
    if (state.step === 'opened') {
      addButton('Ya, bisa dibuka', () => { learn({ zip: 'bisa dibuka' }); compareNext(); });
      addButton('Tidak bisa', () => { learn({ zip: 'TIDAK bisa dibuka' }); compareNext(); });
    } else if (state.step === 'early' || state.step === 'done') {
      addButton('Ulangi dari awal', restart);
    }
    if (state.step !== 'done') addButton('Lewati', skip);
  }

  // ---- steps --------------------------------------------------------------

  function go(step, changes) {
    save(Object.assign({}, changes, { step: step }));
    hint = '';
    clickedAt = 0;
    note('langkah: ' + step);
    render();
    if (step === 'drop') awaitDrop();
    if (step === 'done') summarize();
  }

  function restart() {
    const { openAt } = state;
    save(Object.assign(fresh(), { openAt: openAt }));
    go('pick');
  }

  function skip() {
    note('dilewati: ' + state.step);
    if (state.step === 'zip' || state.step === 'opened') compareNext();
    else if (state.step === 'again') go('done');
    else go('zip');
  }

  // The last step tells how iOS names a video that is picked twice; a video
  // picked again after a reload has already told us.
  function compareNext() {
    go(state.file && !state.result.again ? 'again' : 'done');
  }

  function summarize() {
    const r = state.result;
    note('HASIL: kunci layar = ' + (r.lock || 'tidak diuji') +
      '; dipilih ulang = ' + (r.again || 'tidak diuji') +
      '; isi = ' + (r.content || 'tidak diuji') +
      '; dilanjutkan = ' + (r.resumed || 'tidak perlu') +
      '; kiriman = ' + (r.drop || 'tidak diuji') +
      '; zip = ' + (r.zip || 'tidak diuji'), r);
  }

  let dropTimer = null;

  function awaitDrop() {
    clearTimeout(dropTimer);
    dropTimer = setTimeout(() => {
      if (state.step !== 'drop') return;
      learn({ drop: 'TIDAK muncul sendiri dalam ' + DROP_SECONDS + ' dtk' });
      go('zip');
    }, DROP_SECONDS * 1000);
    checkDrop();
  }

  function checkDrop() {
    if (state.step !== 'drop') return;
    if (outbox.querySelectorAll('.drop').length <= state.drops) return;
    clearTimeout(dropTimer);
    if (!state.result.drop) learn({ drop: 'muncul sendiri' });
    go('zip');
  }

  // ---- the page itself ----------------------------------------------------

  // False until `opened` knows how the last visit ended. Before that, a row
  // that says "terkirim" is about an upload of that visit.
  let ready = false;

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      save({ hiddenAt: Date.now() });
      note('halaman tersembunyi');
      return;
    }
    const seconds = state.hiddenAt ? secondsSince(state.hiddenAt) : 0;
    save({ hiddenAt: 0, unloadAt: 0 });
    note('halaman terlihat lagi setelah ' + seconds + ' dtk', { seconds: seconds });
    if (state.step === 'lock' && seconds >= LOCK_SECONDS) {
      learn({ lock: 'halaman tetap hidup (' + seconds + ' dtk tersembunyi)' });
      go('wait');
    } else if (state.step === 'lock') {
      hint = 'Baru ' + seconds + ' detik. Kunci lagi, kali ini ±20 detik.';
      render();
    } else if (state.step === 'pick' && clickedAt) {
      hint = 'Kalau langkah 2 belum muncul dalam 1 menit, pilih videonya sekali lagi.';
      render();
    }
  });

  window.addEventListener('pagehide', (e) => {
    save({ unloadAt: Date.now() });
    note('halaman ditutup atau dimuat ulang' + (e.persisted ? ' (disimpan Safari)' : ''));
  });

  window.addEventListener('pageshow', (e) => {
    if (!e.persisted) return;
    save({ openAt: Date.now(), hiddenAt: 0, unloadAt: 0 });
    note('halaman kembali dari simpanan Safari');
  });

  async function opened() {
    const entry = performance.getEntriesByType('navigation')[0];
    const sameTab = sessionStorage.getItem(TAB_KEY) !== null;
    sessionStorage.setItem(TAB_KEY, '1');
    let before = 'pertama kali';
    if (!sameTab && state.openAt) before = 'halaman lama ada di tab lain';
    else if (state.unloadAt) before = 'sebelumnya ditutup dengan wajar';
    else if (state.hiddenAt) before = 'sebelumnya DIMATIKAN iOS, ' + secondsSince(state.hiddenAt) + ' dtk setelah tersembunyi';
    else if (state.openAt) before = 'sebelumnya MATI selagi terlihat';
    save({ openAt: Date.now(), hiddenAt: 0, unloadAt: 0 });
    note('halaman utama dibuka (' + ((entry && entry.type) || '?') + ', ' +
      (sameTab ? 'tab sama' : 'tab baru') + '): ' + before);

    const running = (state.step === 'lock' || state.step === 'wait') && state.file;
    if (!running) ready = true;
    if (state.step === 'drop') { render(); awaitDrop(); return; }
    if (!running) { render(); return; }
    // An upload was running when the page went away. How far did it get?
    let progress = null;
    const id = uploadId();
    if (id) {
      try {
        const res = await fetch('/api/v2/uploads/' + id, { headers: auth, cache: 'no-store' });
        if (res.ok) progress = await res.json();
      } catch (_) { /* shown without the amount */ }
    }
    ready = true;
    learn({ lock: 'halaman dimuat ulang (' + before + ')' });
    if (progress && progress.done) {
      go('drop');
    } else {
      go('repick', {
        stopped: progress ? formatSize(progress.offset) + ' dari ' + formatSize(state.file.size) : null,
      });
    }
  }

  // ---- picking files ------------------------------------------------------

  input.addEventListener('click', () => {
    clickedAt = Date.now();
    hint = '';
    note('pemilih file dibuka');
    render();
  });

  input.addEventListener('cancel', () => {
    clickedAt = 0;
    note('pemilih file dibatalkan');
    render();
  });

  async function readFirst(file) {
    reading = true;
    render();
    try {
      const block = Math.max(4 * 1024 * 1024, Math.ceil(file.size / BLOCKS));
      save({ sums: { block: block, list: await sumBlocks(file, block) } });
      note('isi video dibaca: ' + state.sums.list.length + ' blok');
    } catch (e) { note('isi video tidak bisa dibaca: ' + e.message); }
    reading = false;
    render();
  }

  async function readAgain(file) {
    let content;
    try {
      content = await compareContent(file);
    } catch (e) { content = 'tidak bisa dibaca: ' + e.message; }
    learn({ content: content });
    note('isi video yang dipilih lagi: ' + content);
  }

  // Runs before app.js sees the files (capture phase).
  document.addEventListener('change', (event) => {
    if (event.target !== input) return;
    const files = Array.from(input.files || []);
    if (files.length === 0) return;
    const waited = clickedAt ? secondsSince(clickedAt) + ' dtk setelah pemilih dibuka' : 'waktu tidak diketahui';
    const largest = files.reduce((a, b) => (b.size > a.size ? b : a));
    const picked = { name: largest.name, size: largest.size, modified: largest.lastModified, type: largest.type };
    clickedAt = 0;
    note(files.length + ' file terpilih (' + formatSize(picked.size) + '), ' + waited, picked);

    if (state.file && (state.step === 'repick' || state.step === 'again')) {
      const compared = 'nama ' + yesNo(picked.name === state.file.name) +
        ', ukuran ' + yesNo(picked.size === state.file.size) +
        ', tanggal ' + yesNo(picked.modified === state.file.modified);
      learn({ again: compared });
      note('video yang sama dipilih lagi: ' + compared, { first: state.file, second: picked });
      if (state.step === 'again') {
        // Only compared, not sent: app.js does not get to see it.
        event.stopImmediatePropagation();
        input.value = '';
        hint = 'Membandingkan isinya…';
        render();
        readAgain(largest).then(() => { if (state.step === 'again') go('done'); });
        return;
      }
      // The row of the upload tells if it goes on; see below.
      learn({ resumed: 'TIDAK, mulai dari nol' });
      go('wait', { second: { name: picked.name, size: picked.size, modified: picked.modified } });
      readAgain(largest);
      return;
    }
    if (state.step !== 'pick' && state.step !== 'early') { render(); return; }
    if (picked.size < BIG) {
      hint = 'File itu hanya ' + formatSize(picked.size) + ' dan akan selesai sebelum sempat diuji. Pilih yang lebih besar.';
      render();
      return;
    }
    go('lock', {
      file: { name: picked.name, size: picked.size, modified: picked.modified },
      drops: outbox.querySelectorAll('.drop').length,
    });
    readFirst(largest);
  }, true);

  // ---- upload and drop lists ----------------------------------------------

  const phases = new WeakMap();

  function phaseOf(item, text) {
    if (item.classList.contains('ok')) return 'selesai';
    if (item.classList.contains('failed')) return 'GAGAL';
    if (/Terputus|Menyambung/.test(text)) return 'terputus';
    if (/^Memeriksa/.test(text)) return 'diperiksa';
    return text.indexOf(' / ') >= 0 ? 'berjalan' : 'menunggu';
  }

  const remarks = new WeakMap();

  // What app.js says below a row about going on with an earlier upload.
  function readRemark(item) {
    const remark = item.querySelector('.note');
    const text = remark && !remark.hidden ? remark.textContent : '';
    if (!text || remarks.get(item) === text) return;
    remarks.set(item, text);
    note('catatan unggahan: ' + text);
    const from = /^Dilanjutkan dari (.*)\.$/.exec(text);
    learn({ resumed: from ? 'ya, dari ' + from[1] : 'TIDAK, isinya berbeda' });
  }

  new MutationObserver(() => {
    for (const item of Array.from(uploads.children)) {
      readRemark(item);
      const text = item.querySelector('.muted').textContent;
      const phase = phaseOf(item, text);
      if (phases.get(item) === phase) continue;
      phases.set(item, phase);
      note('unggahan ' + phase + ': ' + text);
      // An upload that goes on has the name of the first pick again.
      const name = item.querySelector('.name').textContent;
      if (!ready || !picks().some((one) => one.name === name)) continue;
      if (phase === 'GAGAL') { hint = 'Unggahan gagal: ' + text; render(); }
      if (phase === 'selesai' && state.step === 'lock') go('early');
      if (phase === 'selesai' && state.step === 'wait') go('drop');
    }
  }).observe(uploads, {
    childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ['class'],
  });

  let listed = '';

  new MutationObserver(() => {
    const rows = Array.from(stoppedList.children).filter((item) => !item.hidden)
      .map((item) => item.querySelector('.muted').textContent).join('; ');
    if (rows === listed) return;
    listed = rows;
    note('kotak "Belum selesai": ' + (rows || 'kosong'));
  }).observe(stoppedList, {
    childList: true, subtree: true, attributes: true, attributeFilter: ['hidden'],
  });

  new MutationObserver(checkDrop).observe(outbox, { childList: true });

  document.getElementById('refresh').addEventListener('click', () => {
    note('tombol Muat ulang diketuk');
    if (state.step === 'drop') learn({ drop: 'muncul setelah Muat ulang diketuk' });
  });

  outbox.addEventListener('click', (event) => {
    const link = event.target.closest('a');
    if (!link) return;
    const isZip = /\.zip$/i.test(link.getAttribute('download') || '');
    note((isZip ? 'zip' : 'file') + ' diketuk');
    if (isZip && state.step === 'zip') go('opened');
  });

  opened();
})();
