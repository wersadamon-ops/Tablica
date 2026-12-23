import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';

const root = process.cwd();
const webDir = path.join(root, 'web');
const webSrcDir = path.join(webDir, 'src');
const webDistDir = path.join(webDir, 'dist');

function walkFiles(dir, extFilter) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkFiles(full, extFilter));
    } else if (!extFilter || extFilter(entry.name)) {
      out.push(full);
    }
  }
  return out;
}

// 1. Sprawdzenie spójności wszystkich identyfikatorów DOM:
//    - Panel Nauczyciela: web/index.html <-> web/src/** (poza moderator/)
//    - Panel Moderatora:  web/moderator.html <-> web/src/moderator/**
const indexHtml = fs.readFileSync(path.join(webDir, 'index.html'), 'utf8');
const modHtml = fs.readFileSync(path.join(webDir, 'moderator.html'), 'utf8');
const indexIds = new Set([...indexHtml.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
const modHtmlIds = new Set([...modHtml.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));

const tsFiles = walkFiles(webSrcDir, (name) => name.endsWith('.ts'));
assert.ok(tsFiles.length >= 12, `Oczekiwano >= 12 modułów TS w web/src, znaleziono ${tsFiles.length}`);

const teacherMissingIds = [];
const modMissingIds = [];
const teacherDomIds = new Set();
const modDomIds = new Set();
const anyTypeViolations = [];

const requireFromWeb = createRequire(path.join(webDir, 'package.json'));
const ts = requireFromWeb('typescript');

function findAnyKeywords(sourceFile) {
  const hits = [];
  function visit(node) {
    if (node.kind === ts.SyntaxKind.AnyKeyword) {
      const { line } = sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile));
      hits.push(line + 1);
    }
    ts.forEachChild(node, visit);
  }
  visit(sourceFile);
  return hits;
}

for (const file of tsFiles) {
  const rel = path.relative(root, file).replace(/\\/g, '/');
  const src = fs.readFileSync(file, 'utf8');
  const isModeratorModule = rel.startsWith('web/src/moderator/');

  // Higiena TS: zakaz używania typu `any` (weryfikacja AST TypeScript) oraz natywnego window.prompt
  assert.ok(!src.includes('window.prompt('), `Wykryto niedozwolone window.prompt() w ${rel}`);
  const sf = ts.createSourceFile(file, src, ts.ScriptTarget.ES2022, true);
  for (const lineNum of findAnyKeywords(sf)) {
    anyTypeViolations.push(`${rel}:${lineNum}`);
  }

  for (const m of src.matchAll(/(?:getElementById|elById|modEl)\(\s*['"]([^'"]+)['"]/g)) {
    const domId = m[1];
    if (isModeratorModule) {
      modDomIds.add(domId);
      if (!modHtmlIds.has(domId)) {
        modMissingIds.push({ file: rel, id: domId });
      }
    } else {
      teacherDomIds.add(domId);
      if (!indexIds.has(domId)) {
        teacherMissingIds.push({ file: rel, id: domId });
      }
    }
  }
}

assert.deepEqual(anyTypeViolations, [], `Wykryto niedozwolony typ 'any': ${JSON.stringify(anyTypeViolations)}`);
assert.deepEqual(teacherMissingIds, [], `Brakujące ID w web/index.html: ${JSON.stringify(teacherMissingIds)}`);
assert.deepEqual(modMissingIds, [], `Brakujące ID w web/moderator.html: ${JSON.stringify(modMissingIds)}`);
assert.ok(teacherDomIds.size >= 190, `Oczekiwano >= 190 powiązań DOM Nauczyciela, było ${teacherDomIds.size}`);
assert.ok(modDomIds.size >= 30, `Oczekiwano >= 30 powiązań DOM Moderatora, było ${modDomIds.size}`);

// 2. Weryfikacja zbudowanych artefaktów w web/dist/
assert.ok(fs.existsSync(webDistDir), 'Brak katalogu web/dist — uruchom npm run build w web/');
for (const requiredFile of ['index.html', 'moderator.html', 'icon.svg']) {
  const full = path.join(webDistDir, requiredFile);
  assert.ok(fs.existsSync(full), `Brak wymaganego pliku w web/dist/: ${requiredFile}`);
}
const distAssetsDir = path.join(webDistDir, 'assets');
assert.ok(fs.existsSync(distAssetsDir), 'Brak katalogu web/dist/assets');
const assetFiles = fs.readdirSync(distAssetsDir);
const jsAssets = assetFiles.filter((f) => f.endsWith('.js'));
const cssAssets = assetFiles.filter((f) => f.endsWith('.css'));
assert.ok(jsAssets.length >= 2, `Oczekiwano >= 2 bundli JS w web/dist/assets, było ${jsAssets.length}`);
assert.ok(cssAssets.length >= 2, `Oczekiwano >= 2 arkuszy CSS w web/dist/assets, było ${cssAssets.length}`);

// Sprawdzenie, że HTML-e w web/dist wskazują istniejące pliki w assets/
for (const htmlName of ['index.html', 'moderator.html']) {
  const builtHtml = fs.readFileSync(path.join(webDistDir, htmlName), 'utf8');
  const refs = [...builtHtml.matchAll(/(?:src|href)="\.?\/?(assets\/[^"]+)"/g)].map((m) => m[1]);
  assert.ok(refs.length >= 2, `web/dist/${htmlName} powinien odwoływać się do bundli w assets/`);
  for (const ref of refs) {
    assert.ok(fs.existsSync(path.join(webDistDir, ref)), `web/dist/${htmlName} wskazuje brakujący plik ${ref}`);
  }
}

// Weryfikacja obecności kluczowych endpointów v4.0 w zbudowanych bundlach
const allBuiltJs = jsAssets.map((f) => fs.readFileSync(path.join(distAssetsDir, f), 'utf8')).join('\n');
for (const endpoint of [
  '/ws/teacher',
  '/ws/teacher/video',
  '/ws/moderator',
  '/api/classroom-mode',
  '/api/reset-room',
  '/api/lesson-steps',
  '/api/lesson-templates',
  '/api/timer',
  '/api/poll/start',
  '/api/checkin/request',
  '/zip',
  '/api/pairing/download-agent',
  '/api/moderator/auth',
]) {
  assert.ok(allBuiltJs.includes(endpoint), `Zbudowany bundle web/dist nie zawiera endpointu ${endpoint}`);
}

// 3. Test jednostkowy prawdziwego kodu z web/src/types/protocol.ts
//    (kompilacja TypeScript -> ESM przez web/node_modules/typescript)
const protocolTsSrc = fs.readFileSync(path.join(webSrcDir, 'types/protocol.ts'), 'utf8');
const transpiled = ts.transpileModule(protocolTsSrc, {
  compilerOptions: {
    module: ts.ModuleKind.ESNext,
    target: ts.ScriptTarget.ES2022,
    strict: true,
  },
});
const protocolDataUrl = `data:text/javascript;base64,${Buffer.from(transpiled.outputText, 'utf8').toString('base64')}`;
const protocolMod = await import(protocolDataUrl);

assert.equal(protocolMod.TEACHER_VIDEO_FRAME_MAGIC, 0x01);
assert.equal(protocolMod.VOICE_PACKET_MAGIC, 0x03);
assert.equal(protocolMod.VOICE_CODEC_ULAW, 0x01);
assert.equal(protocolMod.VOICE_MAX_PAYLOAD_BYTES, 4096);

function makeTeacherBinaryPacket({ magic = 0x01, fmtByte = 0, width = 1920, height = 1080, flags = 1, stationId = 'pc_01', payload = [0xff, 0xd8, 0xff] }) {
  const sidBytes = Buffer.from(stationId, 'utf8');
  const buf = new Uint8Array(8 + sidBytes.length + payload.length);
  buf[0] = magic;
  buf[1] = fmtByte;
  buf[2] = width & 0xff;
  buf[3] = (width >> 8) & 0xff;
  buf[4] = height & 0xff;
  buf[5] = (height >> 8) & 0xff;
  buf[6] = flags;
  buf[7] = sidBytes.length;
  buf.set(sidBytes, 8);
  buf.set(payload, 8 + sidBytes.length);
  return buf.buffer;
}

// 3a. parseTeacherBinaryFrame — poprawne formaty JPEG (0), WebP (1), TileDelta (2)
const jpegFrame = protocolMod.parseTeacherBinaryFrame(
  makeTeacherBinaryPacket({ fmtByte: 0, width: 1920, height: 1080, flags: 1, stationId: 'stanowisko_01', payload: [1, 2, 3, 4] })
);
assert.ok(jpegFrame, 'Powinno zdekodować ramkę JPEG 0x01');
assert.equal(jpegFrame.format, 'jpeg');
assert.equal(jpegFrame.width, 1920);
assert.equal(jpegFrame.height, 1080);
assert.equal(jpegFrame.isKeyframe, true);
assert.equal(jpegFrame.stationId, 'stanowisko_01');
assert.deepEqual([...jpegFrame.payload], [1, 2, 3, 4]);

const webpFrame = protocolMod.parseTeacherBinaryFrame(
  makeTeacherBinaryPacket({ fmtByte: 1, width: 640, height: 360, flags: 0, stationId: 'pc_02', payload: [9, 8] })
);
assert.ok(webpFrame, 'Powinno zdekodować ramkę WebP 0x01');
assert.equal(webpFrame.format, 'web_p');
assert.equal(webpFrame.width, 640);
assert.equal(webpFrame.height, 360);
assert.equal(webpFrame.isKeyframe, false);

const tdFrame = protocolMod.parseTeacherBinaryFrame(
  makeTeacherBinaryPacket({ fmtByte: 2, width: 1600, height: 900, flags: 1, stationId: 'pc_03', payload: [0x54, 0x44, 0x54, 0x31] })
);
assert.ok(tdFrame, 'Powinno zdekodować ramkę TileDelta 0x01');
assert.equal(tdFrame.format, 'tile_delta');
assert.deepEqual([...tdFrame.payload], [0x54, 0x44, 0x54, 0x31]);

// 3b. parseTeacherBinaryFrame — odrzucanie uszkodzonych/nieprawidłowych ramek
assert.equal(protocolMod.parseTeacherBinaryFrame(new ArrayBuffer(7)), null, 'Ramka < 8 B musi zwrócić null');
assert.equal(protocolMod.parseTeacherBinaryFrame(makeTeacherBinaryPacket({ magic: 0x02 })), null, 'Zły magic 0x02 musi zwrócić null');
assert.equal(protocolMod.parseTeacherBinaryFrame(makeTeacherBinaryPacket({ fmtByte: 9 })), null, 'Nieznany format musi zwrócić null');
const truncatedSid = new Uint8Array(makeTeacherBinaryPacket({ stationId: 'pc_01', payload: [1] }));
truncatedSid[7] = 99;
assert.equal(protocolMod.parseTeacherBinaryFrame(truncatedSid.buffer), null, 'Przepełniony sid_len musi zwrócić null');

// 3c. packVoicePacket — weryfikacja nagłówka 8 B (magic 0x03, codec 0x01, LE u16 seq/rate/len) i limitu 4096 B
const voiceSamples = new Uint8Array([0x7f, 0x80, 0xfe, 0x10]);
const voiceBuf = protocolMod.packVoicePacket(0x1234, 16000, voiceSamples);
const voiceBytes = new Uint8Array(voiceBuf);
assert.equal(voiceBytes.length, 8 + 4);
assert.equal(voiceBytes[0], 0x03);
assert.equal(voiceBytes[1], 0x01);
assert.equal(voiceBytes[2] | (voiceBytes[3] << 8), 0x1234);
assert.equal(voiceBytes[4] | (voiceBytes[5] << 8), 16000);
assert.equal(voiceBytes[6] | (voiceBytes[7] << 8), 4);
assert.deepEqual([...voiceBytes.subarray(8)], [0x7f, 0x80, 0xfe, 0x10]);

const oversized = new Uint8Array(5000).fill(0x55);
const clampedVoice = new Uint8Array(protocolMod.packVoicePacket(65537, 16000, oversized));
assert.equal(clampedVoice.length, 8 + 4096);
assert.equal(clampedVoice[2] | (clampedVoice[3] << 8), 1);
assert.equal(clampedVoice[6] | (clampedVoice[7] << 8), 4096);

console.log(
  `E2E_UI_SMOKE_OK: ts_modules=${tsFiles.length} teacher_dom_ids=${teacherDomIds.size} mod_dom_ids=${modDomIds.size} dist_js=${jsAssets.length} dist_css=${cssAssets.length} binary_tests=PASS`
);
