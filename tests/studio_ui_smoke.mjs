import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const webDir = path.join(root, 'web-ui');

// 1. Sprawdzenie wszystkich ID w studio.html vs web-ui/studio/*.js
const studioHtml = fs.readFileSync(path.join(webDir, 'studio.html'), 'utf8');
const studioHtmlIds = new Set([...studioHtml.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
const studioJsFiles = fs
  .readdirSync(path.join(webDir, 'studio'))
  .filter((f) => f.endsWith('.js'))
  .map((f) => path.join(webDir, 'studio', f));

const missingStudioIds = [];
let studioDomCalls = 0;
for (const file of studioJsFiles) {
  const src = fs.readFileSync(file, 'utf8');
  for (const m of src.matchAll(/getElementById\('([^']+)'\)/g)) {
    studioDomCalls += 1;
    if (!studioHtmlIds.has(m[1])) {
      missingStudioIds.push({ file: path.relative(root, file), id: m[1] });
    }
  }
}
assert.deepEqual(missingStudioIds, [], `Brakujące ID w studio.html: ${JSON.stringify(missingStudioIds)}`);
assert.ok(studioDomCalls >= 40, `Oczekiwano >= 40 powiązań DOM w studio/*.js, było ${studioDomCalls}`);

// 2. Sprawdzenie tytułu pod białą listę ContentGuard ("Tablica RMM" + "Arena Studio")
assert.ok(studioHtml.includes('<title>Tablica RMM — Arena Studio OS</title>'), 'Brak bezpiecznego tytułu dla ContentGuard');

// 3. Sprawdzenie ID panelu sterowania Arena Studio w index.html
const indexHtml = fs.readFileSync(path.join(webDir, 'index.html'), 'utf8');
const indexIds = new Set([...indexHtml.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
const requiredTeacherIds = [
  'btn-open-studio-control',
  'dialog-studio',
  'form-studio-config',
  'studio-mode-select',
  'studio-level-select',
  'studio-warmup-mins',
  'studio-class-goal',
  'studio-autostart-checkbox',
  'studio-status-summary',
  'studio-profiles-admin-list',
  'btn-studio-launch-now',
  'btn-studio-disable',
  'btn-studio-save',
  'btn-studio-save-and-open'
];
const missingTeacherIds = requiredTeacherIds.filter((id) => !indexIds.has(id));
assert.deepEqual(missingTeacherIds, [], `Brakujące ID Studio w index.html: ${JSON.stringify(missingTeacherIds)}`);

// 4. Sprawdzenie eksportów i importów między modułami web-ui/studio/*.js
const exportedByFile = new Map();
for (const file of studioJsFiles) {
  const src = fs.readFileSync(file, 'utf8');
  const ex = new Set();
  for (const m of src.matchAll(/^export\s+(?:async\s+function|function|const|let)\s+([A-Za-z0-9_]+)/gm)) {
    ex.add(m[1]);
  }
  exportedByFile.set(path.resolve(file), ex);
}
for (const file of studioJsFiles) {
  const src = fs.readFileSync(file, 'utf8');
  for (const m of src.matchAll(/^import\s+\{([^}]+)\}\s+from\s+'([^']+)';/gm)) {
    const names = m[1].split(',').map((s) => s.trim()).filter(Boolean);
    const target = path.resolve(path.dirname(file), m[2]);
    assert.ok(exportedByFile.has(target), `Nieistniejący import ${m[2]} w ${path.relative(root, file)}`);
    for (const sym of names) {
      assert.ok(
        exportedByFile.get(target).has(sym),
        `Symbol '${sym}' nie istnieje w ${m[2]} (użyty w ${path.relative(root, file)})`
      );
    }
  }
}

console.log(
  `STUDIO_UI_SMOKE_OK: studio_modules=${studioJsFiles.length} studio_dom_ids=${studioDomCalls} teacher_studio_ids=${requiredTeacherIds.length}`
);
