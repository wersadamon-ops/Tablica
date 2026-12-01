import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

const root = process.cwd();
const webDir = path.join(root, 'web-ui');
const indexHtml = fs.readFileSync(path.join(webDir, 'index.html'), 'utf8');

// 1. Sprawdzenie spójności wszystkich identyfikatorów DOM pomiędzy HTML i modułami JS
const htmlIds = new Set([...indexHtml.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
const jsFiles = [
  path.join(webDir, 'app.js'),
  ...fs
    .readdirSync(path.join(webDir, 'js'))
    .filter((f) => f.endsWith('.js'))
    .map((f) => path.join(webDir, 'js', f))
];

const missingIds = [];
const allGetElementByIdCalls = new Set();
for (const file of jsFiles) {
  const src = fs.readFileSync(file, 'utf8');
  for (const m of src.matchAll(/getElementById\('([^']+)'\)/g)) {
    allGetElementByIdCalls.add(m[1]);
    if (!htmlIds.has(m[1])) {
      missingIds.push({ file: path.relative(root, file), id: m[1] });
    }
  }
}
assert.deepEqual(missingIds, [], `Brakujące ID w index.html: ${JSON.stringify(missingIds)}`);
assert.ok(allGetElementByIdCalls.size >= 170, 'Oczekiwano >= 170 powiązań DOM');

// 2. Sprawdzenie statycznych importów i eksportów między wszystkimi modułami ES
const exportedByFile = new Map();
for (const file of jsFiles) {
  const src = fs.readFileSync(file, 'utf8');
  const exportsSet = new Set();
  for (const m of src.matchAll(/^export\s+(?:async\s+function|function|const|let)\s+([A-Za-z0-9_]+)/gm)) {
    exportsSet.add(m[1]);
  }
  exportedByFile.set(path.resolve(file), exportsSet);
}

for (const file of jsFiles) {
  const src = fs.readFileSync(file, 'utf8');
  const importedHere = new Set();
  for (const m of src.matchAll(/^import\s+\{([^}]+)\}\s+from\s+'([^']+)';/gm)) {
    const importedNames = m[1].split(',').map((s) => s.trim()).filter(Boolean);
    const targetFile = path.resolve(path.dirname(file), m[2]);
    assert.ok(exportedByFile.has(targetFile), `Nieistniejący import ${m[2]} w ${path.relative(root, file)}`);
    const targetExports = exportedByFile.get(targetFile);
    for (const sym of importedNames) {
      importedHere.add(sym);
      assert.ok(
        targetExports.has(sym),
        `Symbol '${sym}' importowany w ${path.relative(root, file)} nie jest eksportowany z ${m[2]}`
      );
    }
  }

  // Audyt niezaimportowanych symboli używanych między modułami (ochrona przed ReferenceError w runtime)
  const resolvedFile = path.resolve(file);
  const declaredHere = new Set(exportedByFile.get(resolvedFile) || []);
  for (const m of src.matchAll(/(?:^|\n)\s*(?:async\s+)?function\s+([A-Za-z0-9_$]+)/g)) {
    declaredHere.add(m[1]);
  }
  for (const m of src.matchAll(/(?:^|\n)\s*(?:const|let|var)\s+([A-Za-z0-9_$]+)/g)) {
    declaredHere.add(m[1]);
  }
  const missingImports = [];
  for (const [expFile, expSet] of exportedByFile.entries()) {
    if (expFile === resolvedFile) continue;
    for (const sym of expSet) {
      if (importedHere.has(sym) || declaredHere.has(sym)) continue;
      const re = new RegExp(`(?<![.\\w$])${sym}(?![\\w$:])`);
      let used = false;
      for (const line of src.split('\n')) {
        const codeOnly = line.replace(/\/\/.*$/, '');
        if (re.test(codeOnly)) {
          used = true;
          break;
        }
      }
      if (used) {
        missingImports.push(`${sym} (z ${path.relative(root, expFile)})`);
      }
    }
  }
  assert.deepEqual(
    missingImports,
    [],
    `Brakujące importy w ${path.relative(root, file)}: ${missingImports.join(', ')}`
  );
}

// 3. Minimalny mock DOM/Browser API do uruchomienia prawdziwego importu ES Modules i flow UI
class MockElement {
  constructor(tag = 'div', id = '') {
    this.tagName = tag.toUpperCase();
    this.id = id;
    this.value = '';
    this.checked = false;
    this.disabled = false;
    this.hidden = false;
    this.open = false;
    this.textContent = '';
    this.innerHTML = '';
    this.children = [];
    this.listeners = new Map();
    this.attrs = new Map();
    this.style = { setProperty() {}, removeProperty() {} };
    this.dataset = {};
    this.classList = {
      _set: new Set(),
      add: (...c) => c.forEach((x) => this.classList._set.add(x)),
      remove: (...c) => c.forEach((x) => this.classList._set.delete(x)),
      toggle: (x, force) => {
        if (force === undefined) {
          if (this.classList._set.has(x)) this.classList._set.delete(x);
          else this.classList._set.add(x);
        } else if (force) {
          this.classList._set.add(x);
        } else {
          this.classList._set.delete(x);
        }
      },
      contains: (x) => this.classList._set.has(x)
    };
  }
  addEventListener(ev, fn) {
    if (!this.listeners.has(ev)) this.listeners.set(ev, []);
    this.listeners.get(ev).push(fn);
  }
  dispatchEvent(ev) {
    const list = this.listeners.get(ev.type) || [];
    for (const fn of list) fn(ev);
  }
  setAttribute(k, v) { this.attrs.set(k, String(v)); }
  removeAttribute(k) { this.attrs.delete(k); }
  getAttribute(k) { return this.attrs.get(k) ?? null; }
  appendChild(ch) { this.children.push(ch); return ch; }
  append(...chs) { this.children.push(...chs); }
  remove() {}
  focus() {}
  showModal() { this.open = true; }
  close() { this.open = false; }
  getContext() { return { clearRect() {}, drawImage() {}, fillRect() {}, getImageData: () => ({ data: new Uint8ClampedArray(4) }) }; }
  querySelectorAll() { return []; }
  querySelector() { return null; }
  getBoundingClientRect() { return { left: 0, top: 0, width: 800, height: 600, right: 800, bottom: 600 }; }
  closest() { return null; }
}

const domRegistry = new Map();
for (const id of htmlIds) {
  domRegistry.set(id, new MockElement('div', id));
}
if (domRegistry.has('btn-toggle-file-lock')) {
  domRegistry.get('btn-toggle-file-lock').setAttribute('aria-pressed', 'true');
}

const apiCalls = [];
const sentWsMessages = [];
const lsStore = new Map();
globalThis.localStorage = {
  getItem: (k) => (lsStore.has(k) ? lsStore.get(k) : null),
  setItem: (k, v) => { lsStore.set(k, String(v)); },
  removeItem: (k) => { lsStore.delete(k); }
};
globalThis.window = globalThis;
globalThis.addEventListener = () => {};
globalThis.removeEventListener = () => {};
globalThis.location = { protocol: 'https:', host: '127.0.0.1:8443', origin: 'https://127.0.0.1:8443' };
globalThis.HTMLDialogElement = class extends MockElement {};
globalThis.requestAnimationFrame = (fn) => setTimeout(fn, 0);
globalThis.cancelAnimationFrame = (id) => clearTimeout(id);
Object.defineProperty(globalThis, 'navigator', {
  value: { clipboard: { writeText: async () => {} } },
  configurable: true
});
globalThis.document = {
  getElementById: (id) => domRegistry.get(id) || null,
  createElement: (tag) => new MockElement(tag),
  createElementNS: (_ns, tag) => new MockElement(tag),
  querySelectorAll: () => [],
  querySelector: () => null,
  addEventListener: () => {},
  visibilityState: 'visible',
  fullscreenElement: null
};
globalThis.IntersectionObserver = class {
  observe() {}
  disconnect() {}
};
globalThis.WebSocket = class {
  static OPEN = 1;
  constructor(url) {
    this.url = url;
    this.readyState = 1;
    this.listeners = new Map();
    setTimeout(() => {
      const openFns = this.listeners.get('open') || [];
      for (const fn of openFns) fn({});
    }, 0);
  }
  addEventListener(ev, fn) {
    if (!this.listeners.has(ev)) this.listeners.set(ev, []);
    this.listeners.get(ev).push(fn);
  }
  send(data) {
    try {
      sentWsMessages.push(JSON.parse(data));
    } catch {
      sentWsMessages.push(data);
    }
  }
  close() {}
};
globalThis.fetch = async (url, opts = {}) => {
  apiCalls.push({ url, method: opts.method || 'GET', body: opts.body ? JSON.parse(opts.body) : null });
  const makeResp = (payload) => ({
    ok: true,
    status: 200,
    text: async () => JSON.stringify(payload),
    json: async () => payload
  });
  if (url === '/api/auth/me') {
    return makeResp({ authenticated: true, user: 'nauczyciel' });
  }
  if (url === '/api/state') {
    return makeResp({
      stations: [
        {
          id: 'pc_01',
          name: 'Stanowisko 01',
          hostname: 'PC01',
          os_user: 'uczen',
          ip: '10.0.0.11',
          online: true,
          session_id: 1,
          helper_connected: true,
          locked: false,
          lock_message: '',
          active_window: 'Chrome',
          cpu_percent: 5,
          ram_percent: 40,
          ram_used_mb: 2048,
          ram_total_mb: 8192,
          content_blocked: true,
          exam_mode: false,
          hand_raised: false,
          demo_mode: false,
          personalization_locked: true,
          file_lock_active: true,
          steps_done: 1,
          steps_total: 2,
          voice_receiving: false,
          mac_addr: '',
          agent_version: '3.1.0',
          stream_mode: 'off',
          last_seen_ms: 1,
          desk_slot: { row: 0, col: 0 }
        }
      ],
      layout: { rows: 4, cols: 5, placements: { pc_01: { row: 0, col: 0 } } },
      macros: [],
      quick_apps: [],
      collected_batches: [],
      lesson_steps: { active: false, title: 'Instrukcja', steps: ['Krok A', 'Krok B'], current_step: 0 },
      classroom_mode: 'work',
      voice_active: false,
      server_version: '3.1.0'
    });
  }
  if (url === '/api/classroom-mode') {
    const parsed = opts?.body ? JSON.parse(opts.body) : {};
    return makeResp({ ok: true, mode: parsed.mode || 'work', sent_count: 1, count: 1, outdated_stations: [] });
  }
  if (url === '/api/audio-mute') {
    const parsed = opts?.body ? JSON.parse(opts.body) : {};
    return makeResp({ ok: true, muted: Boolean(parsed.muted), sent_count: 1, count: 1, outdated_stations: [] });
  }
  if (url === '/api/reset-room') {
    return makeResp({
      ok: true,
      mode: 'work',
      lesson_steps: { active: false, title: 'Instrukcja', steps: ['Krok A', 'Krok B'], current_step: null },
      sent_count: 1,
      count: 1
    });
  }
  return makeResp({ ok: true, active: false, sent_count: 1, count: 1 });
};

// 4. Prawdziwe załadowanie ES Modules i wykonanie E2E flow UI
const stateMod = await import(pathToFileURL(path.join(webDir, 'js/state.js')).href);
const policiesMod = await import(pathToFileURL(path.join(webDir, 'js/policies.js')).href);
const voiceStepsMod = await import(pathToFileURL(path.join(webDir, 'js/voice_steps.js')).href);
const wsMod = await import(pathToFileURL(path.join(webDir, 'js/ws.js')).href);
await import(pathToFileURL(path.join(webDir, 'app.js')).href);

await new Promise((r) => setTimeout(r, 80));

const startupToasts = (domRegistry.get('toast-region')?.children || []).map((c) => c.textContent);
assert.equal(startupToasts.length, 0, `Nieoczekiwane błędy/toasty startowe: ${JSON.stringify(startupToasts)}`);
assert.equal(stateMod.state.snapshot.stations.length, 1);
assert.equal(stateMod.state.snapshot.server_version, '3.1.0');
assert.equal(stateMod.state.snapshot.classroom_mode, 'work');
assert.equal(domRegistry.get('btn-mode-attention').getAttribute('aria-pressed'), 'false');
assert.equal(domRegistry.get('mode-attention-label').textContent, 'Zablokuj');
assert.equal(domRegistry.get('btn-toggle-file-lock').getAttribute('aria-pressed'), 'true');
assert.equal(domRegistry.get('btn-toggle-content-block').getAttribute('aria-pressed'), 'true');
assert.ok(domRegistry.get('btn-end-lesson'), 'Brak przycisku #btn-end-lesson');
assert.ok(domRegistry.get('focus-btn-diag'), 'Brak przycisku #focus-btn-diag');
assert.ok(domRegistry.get('focus-quick-reactions'), 'Brak paska szybkich reakcji w Focus');
assert.ok(domRegistry.get('focus-msg-form'), 'Brak formularza szybkiej wiadomości w Focus');
assert.ok(domRegistry.get('focus-msg-input'), 'Brak pola szybkiej wiadomości w Focus');

// Weryfikacja odchudzonej karty: postęp kroków, 1-klikowy przycisk kłódki oraz ostrzeżenie wyłącznie przy problemie
const pc01Refs = stateMod.state.cardRefs.get('pc_01');
assert.ok(pc01Refs && pc01Refs.stepsPill, 'Karta powinna posiadać stepsPill');
assert.ok(pc01Refs.hoverLockBtn, 'Karta powinna posiadać 1-klikowy przycisk hoverLockBtn');
assert.equal(pc01Refs.stepsPill.hidden, false);
assert.equal(pc01Refs.stepsPill.textContent, '✓ 1/2');
assert.ok(pc01Refs.warnPill, 'Karta powinna posiadać warnPill');
assert.equal(pc01Refs.warnPill.hidden, true);
wsMod.handleWsMessage({
  type: 'station_upsert',
  station: {
    ...stateMod.state.snapshot.stations[0],
    ram_percent: 95
  }
});
assert.equal(pc01Refs.warnPill.hidden, false, 'warnPill powinien pojawić się przy RAM >= 90%');

// 1-klikowy przełącznik Zablokuj <-> Odblokuj oraz WS Sprawdzian i wyciszenie audio
await policiesMod.toggleClassroomMode('attention');
const modeCall = apiCalls.find((c) => c.url === '/api/classroom-mode' && c.body?.mode === 'attention');
assert.ok(modeCall, 'Oczekiwano POST /api/classroom-mode z mode=attention');
assert.equal(domRegistry.get('btn-mode-attention').getAttribute('aria-pressed'), 'true');
assert.equal(domRegistry.get('mode-attention-label').textContent, 'Odblokuj');

await policiesMod.toggleClassroomMode('attention');
const unlockModeCall = apiCalls.find((c) => c.url === '/api/classroom-mode' && c.body?.mode === 'work');
assert.ok(unlockModeCall, 'Ponowne kliknięcie Zablokuj powinno przełączyć na mode=work');
assert.equal(domRegistry.get('btn-mode-attention').getAttribute('aria-pressed'), 'false');
assert.equal(domRegistry.get('mode-attention-label').textContent, 'Zablokuj');

wsMod.handleWsMessage({ type: 'classroom_mode_updated', mode: 'exam' });
assert.equal(stateMod.state.snapshot.classroom_mode, 'exam');
assert.equal(domRegistry.get('btn-mode-exam').getAttribute('aria-pressed'), 'true');

await policiesMod.setAudioMute(true);
const muteCall = apiCalls.find((c) => c.url === '/api/audio-mute' && c.body?.muted === true);
assert.ok(muteCall, 'Oczekiwano POST /api/audio-mute z muted=true');
assert.equal(domRegistry.get('btn-quick-mute').getAttribute('aria-pressed'), 'true');

// Przełączenie blokady plików
await policiesMod.setFileLock(false);
assert.equal(domRegistry.get('btn-toggle-file-lock').getAttribute('aria-pressed'), 'false');
const fileLockCall = apiCalls.find((c) => c.url === '/api/file-lock');
assert.ok(fileLockCall && fileLockCall.body.active === false, 'Oczekiwano POST /api/file-lock');

// Atomowy Reset sali (/api/reset-room)
const callsBeforeEnd = apiCalls.length;
await policiesMod.endLessonAndRestoreDefaults();
const endCalls = apiCalls.slice(callsBeforeEnd);
assert.ok(endCalls.some((c) => c.url === '/api/reset-room'), 'Reset sali powinien wywołać POST /api/reset-room');
assert.equal(stateMod.state.snapshot.classroom_mode, 'work');
assert.equal(domRegistry.get('btn-mode-attention').getAttribute('aria-pressed'), 'false');
assert.equal(domRegistry.get('mode-attention-label').textContent, 'Zablokuj');
assert.equal(domRegistry.get('btn-toggle-file-lock').getAttribute('aria-pressed'), 'true');
assert.equal(domRegistry.get('btn-quick-mute').getAttribute('aria-pressed'), 'false');

// Otwarcie edytora kroków, publikacja kroków i obsługa zdarzenia WS lesson_steps_updated
voiceStepsMod.openStepsDialog();
const editorList = domRegistry.get('steps-editor-list');
assert.equal(editorList.children.length, 2, 'Edytor kroków powinien wyrenderować 2 wiersze');
assert.equal(editorList.children[0].children.length, 5, 'Wiersz kroku powinien zawierać [numer, input, ↑, ↓, ×]');

const callsBeforeSteps = apiCalls.length;
await voiceStepsMod.publishLessonSteps(true, true);
const stepsCall = apiCalls.slice(callsBeforeSteps).find((c) => c.url === '/api/lesson-steps');
assert.ok(stepsCall && stepsCall.body?.active === true && stepsCall.body.steps.length === 2, 'Oczekiwano POST /api/lesson-steps z active=true');
wsMod.handleWsMessage({
  type: 'lesson_steps_updated',
  lesson_steps: { active: true, title: 'Zadanie', steps: ['Krok 1'], current_step: 0 }
});
assert.equal(stateMod.state.snapshot.lesson_steps.active, true);

// Weryfikacja przełącznika podglądu na żywo (#btn-toggle-live-preview)
const previewBtn = domRegistry.get('btn-toggle-live-preview');
const previewLbl = domRegistry.get('live-preview-label');
assert.ok(previewBtn && previewLbl, 'Brak przycisku lub etykiety podglądu na żywo');
assert.equal(previewBtn.getAttribute('aria-pressed'), 'true');
assert.equal(previewLbl.textContent, 'Podgląd: WŁ.');

const wsBeforePause = sentWsMessages.length;
previewBtn.dispatchEvent({ type: 'click' });
assert.equal(stateMod.state.livePreviewEnabled, false);
assert.equal(previewBtn.getAttribute('aria-pressed'), 'false');
assert.equal(previewLbl.textContent, 'Podgląd: WYŁ.');
assert.ok(
  sentWsMessages
    .slice(wsBeforePause)
    .some((m) => m.type === 'set_visible_stations' && Array.isArray(m.station_ids) && m.station_ids[0] === '__paused__'),
  'Wyłączenie podglądu powinno wysłać set_visible_stations=["__paused__"]'
);

previewBtn.dispatchEvent({ type: 'click' });
assert.equal(stateMod.state.livePreviewEnabled, true);
assert.equal(previewBtn.getAttribute('aria-pressed'), 'true');
assert.equal(previewLbl.textContent, 'Podgląd: WŁ.');

const errorToasts = (domRegistry.get('toast-region')?.children || []).filter((c) => String(c.className || '').includes('is-error'));
assert.equal(errorToasts.length, 0, `Nieoczekiwane toasty błędów: ${JSON.stringify(errorToasts.map((c) => c.textContent))}`);

// 4. Sprawdzenie spójności DOM ID dla dedykowanego panelu Moderatora (moderator.html <-> moderator.js)
const modHtml = fs.readFileSync(path.join(webDir, 'moderator.html'), 'utf8');
const modJs = fs.readFileSync(path.join(webDir, 'moderator.js'), 'utf8');
const modHtmlIds = new Set([...modHtml.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
const modMissingIds = [];
let modCheckedCount = 0;
for (const m of modJs.matchAll(/getElementById\('([^']+)'\)/g)) {
  modCheckedCount += 1;
  if (!modHtmlIds.has(m[1])) {
    modMissingIds.push(m[1]);
  }
}
assert.deepEqual(modMissingIds, [], `Brakujące ID w moderator.html: ${JSON.stringify(modMissingIds)}`);
assert.ok(modCheckedCount >= 20, `Oczekiwano >= 20 powiązań DOM w moderator.js, było ${modCheckedCount}`);

console.log(
  `E2E_UI_SMOKE_OK: modules=${jsFiles.length} dom_ids=${allGetElementByIdCalls.size} mod_dom_ids=${modCheckedCount} api_calls=${apiCalls.length}`
);
