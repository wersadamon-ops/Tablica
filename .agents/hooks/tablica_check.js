#!/usr/bin/env node
'use strict';

const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const MAX_ERROR_CHARS = 600;
const PROJECT_ROOT = path.resolve(__dirname, '..', '..');

function respond(obj) {
  process.stdout.write(JSON.stringify(obj));
  process.exit(0);
}

function truncate(text, max) {
  const clean = String(text || '').trim();
  if (clean.length <= max) return clean;
  return clean.slice(0, max) + '... [truncated]';
}

function inject(message) {
  respond({
    injectSteps: [
      {
        systemMessage: {
          systemMessage: message
        }
      }
    ]
  });
}

function checkVersionConsistency() {
  const cargoPath = path.join(PROJECT_ROOT, 'Cargo.toml');
  const manifestPath = path.join(PROJECT_ROOT, 'project.manifest.json');
  if (!fs.existsSync(cargoPath) || !fs.existsSync(manifestPath)) return null;

  const cargoRaw = fs.readFileSync(cargoPath, 'utf8');
  const wsMatch = cargoRaw.match(/\[workspace\.package\][\s\S]*?(?=\r?\n\[|$)/);
  const cargoVerMatch = wsMatch && wsMatch[0].match(/^\s*version\s*=\s*"([^"]+)"/m);
  const cargoVer = cargoVerMatch ? cargoVerMatch[1] : null;

  let manifestVer = null;
  try {
    const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
    manifestVer = manifest && manifest.version ? String(manifest.version) : null;
  } catch (err) {
    return `[Tablica Hook] Blad JSON w project.manifest.json: ${err.message}`;
  }

  if (cargoVer && manifestVer && cargoVer !== manifestVer) {
    return `[Tablica Hook] Niezgodnosc wersji: Cargo.toml=${cargoVer} vs project.manifest.json=${manifestVer}. Zsynchronizuj oba pliki przed release.`;
  }
  return null;
}

function checkBiome(resolved) {
  const webDir = path.join(PROJECT_ROOT, 'web');
  const biomeBin = path.join(webDir, 'node_modules', '.bin', 'biome.cmd');
  const cmd = fs.existsSync(biomeBin) ? biomeBin : 'npx';
  const args = fs.existsSync(biomeBin)
    ? ['check', '--no-errors-on-unmatched', resolved]
    : ['biome', 'check', '--no-errors-on-unmatched', resolved];

  const res = spawnSync(cmd, args, {
    cwd: webDir,
    encoding: 'utf8',
    timeout: 4000,
    shell: process.platform === 'win32'
  });

  if (res.status !== 0) {
    const output = (res.stdout || '') + (res.stderr ? '\n' + res.stderr : '');
    return `[Tablica Hook - Biome] Blad w ${path.relative(PROJECT_ROOT, resolved)}:\n${truncate(output, MAX_ERROR_CHARS)}`;
  }
  return null;
}

function handleInput(raw) {
  let input;
  try {
    input = JSON.parse(raw);
  } catch {
    respond({});
  }

  const args = (input && input.toolCall && input.toolCall.args) || {};
  const targetPath = args.Path || args.TargetFile || '';
  if (!targetPath) {
    respond({});
  }

  const resolved = path.resolve(targetPath);
  if (!fs.existsSync(resolved)) {
    respond({});
  }

  const rel = path.relative(PROJECT_ROOT, resolved).replace(/\\/g, '/');
  if (rel.startsWith('..')) {
    respond({});
  }

  if (rel === 'Cargo.toml' || rel === 'project.manifest.json') {
    const err = checkVersionConsistency();
    if (err) inject(err);
    respond({});
  }

  const ext = path.extname(resolved).toLowerCase();
  if (rel.startsWith('web/src/') && ['.ts', '.tsx', '.js', '.jsx', '.css'].includes(ext)) {
    const err = checkBiome(resolved);
    if (err) inject(err);
    respond({});
  }

  respond({});
}

const chunks = [];
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => chunks.push(chunk));
process.stdin.on('end', () => handleInput(chunks.join('')));
process.stdin.on('error', () => respond({}));
