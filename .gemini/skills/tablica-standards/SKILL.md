---
name: tablica-standards
description: Projektowe standardy UX/UI, psychologii lekcji i jakości kodu dla aplikacji Tablica (Rust + Win32 + Vite + Vanilla TypeScript). Wczytaj przed zmianami w panelu nauczyciela, agencie ucznia lub protokole.
---

# Standardy projektu Tablica

## 1. UX/UI i minimalizm
- Projektuj pod szkolne laptopy **`1366x768`** — siatka stanowisk ma zajmować maksimum wysokości ekranu.
- Domyślny widok to **Widok Spokojny** (`livePreviewEnabled = false`), z 1-klikowym podglądem wideo na żywo i przełącznikiem motywu **Jasny / Ciemny** (`:root[data-theme="dark"]`).
- Wszystkie fonty (`@fontsource-variable/inter`) i ikony (`lucide`) muszą działać **w 100% offline w szkolnym LAN** (zero zewnętrznych CDN).
- Szybkie akcje udostępniaj przez **Paletę Poleceń `Ctrl+K`** zamiast mnożyć paski i przyciski w nagłówku.
- **Zakaz** natywnego `window.prompt()` — używaj wyłącznie `<dialog>`.

## 2. Psychologia współpracy i godność ucznia
- **Domyślna polityka startowa (A1):** duży, wyraźny kursor (`personalization_locked = true`) zostaje domyślnie WŁ.; `file_lock_active = false` i `content_blocked = false` (poza trybem Sprawdzian).
- **Zero CAPS LOCK-a** w komunikatach na ekranie ucznia (`lock_overlay.rs`) — spokojny, partnerski język.
- **Dwie formy pauzy:** domyślnie łagodna pauza (bez blokowania klawiatury/myszy) + opcjonalne 5 s uprzedzenia; twarda blokada jako świadoma druga opcja z 30 s watchdogiem i awaryjnym PIN `Ctrl+Alt+Shift+U`.
- **Jawność podglądu:** przy otwarciu Focus / sterowaniu uczeń zawsze widzi subtelny komunikat w HUD.

## 3. Jakość kodu i bramka QA
- **Rust (`crates/`):** zero `.unwrap()`/`.expect()` poza `#[cfg(test)]`; wszystkie nowe pola w `crates/protocol` muszą mieć `#[serde(default)]` dla wstecznej kompatybilności; `ts-rs` wyłącznie w `[dev-dependencies]` (`#[cfg_attr(test, derive(ts_rs::TS))]`).
- **TypeScript (`web/src/`):** zero typu `any`, pełna spójność ID DOM z `web/index.html` i `web/moderator.html`.
- **Przed zakończeniem każdej nietrywialnej zmiany:**
  ```powershell
  Push-Location web; npm run build; Pop-Location
  powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1
  ```
