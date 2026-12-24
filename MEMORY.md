# Pamięć projektu: Tablica

Ostatnia aktualizacja: **2026-12-24**
Pełne archiwum historii: [docs/archive/MEMORY_ARCHIVE.md](docs/archive/MEMORY_ARCHIVE.md)

## Aktualny stan
- **Wersja:** `4.2.10` (`Cargo.toml` + `project.manifest.json`).
- **Stos:** Rust (`crates/protocol`, `crates/agent`, `crates/server`, Win32) + TypeScript/Vite/Biome/Vitest (`web/`).
- **Ostatnie wydanie (`v4.2.10`):** pakiet ergonomii Windows „Tryb Podstawówka” (`apply_junior_classroom_ergonomics` w `user_ops.rs`: wyłączenie StickyKeys/FilterKeys/ToggleKeys, Aero Shake, Snap Assist, Task View, widżetów/czatu na pasku zadań, powiadomień systemowych i z przeglądarek Chrome/Edge; zawsze widoczne paski przewijania; lokalizacja kursora po `Ctrl`) oraz wskaźnik `CAPS` w sidebarze ucznia (`student_sidebar.rs`, `student_hud.rs`).
- **Poprzednie wydanie (`v4.2.9`):** domknięcie bariery okien o lewą krawędź obszaru roboczego (`target_left = work_rc.left - shadow`) w obu sidebarach — okna nie mogą chować się poza żadną z 4 krawędzi ekranu.
- **Poprzednie wydanie (`v4.2.8`):** rozszerzenie bariery okien (`compute_clamped_window_rect`) o dolną i górną krawędź obszaru roboczego (`mi.rcWork.bottom`/`top`), dzięki czemu okna programów nie mogą chować się ani za sidebarem po prawej, ani pod paskiem zadań Windows na dole.
- **Poprzednie wydanie (`v4.2.7`):** twarda bariera okien dla obu sidebarów (`student_sidebar.rs`, `teacher_sidebar.rs`, `student_hud.rs`): `compute_clamped_window_rect` + `SetWinEventHook` (`MOVESIZEEND`, `FOREGROUND`, `OBJECT_SHOW`, `OBJECT_LOCATIONCHANGE`) oraz `EnumWindows` po `position_appbar` i re-rejestracja AppBar na `TaskbarCreated` — okna programów nie mogą chować się za sidebarem (tolerancja 7 px cienia DWM).
- **Poprzednie wydanie (`v4.2.6`):** większe, delikatne (niepogrubione `1.45px`) ikony konturowe i lekkie czcionki `Regular 400` w obu sidebarach (`student_sidebar.rs`, `teacher_sidebar.rs`, `student_hud.rs`); lista kroków ucznia domyślnie zwinięta do kafelka `Steps` w sidebarze i wysuwana jako flyout obok niego.
- **Poprzednie wydanie (`v4.2.5`):** jednolity system wizualny **Kyoto Tactile** (Washi `#F5F5F7` / Sumi `#1D1F24` / Switch Cyan-Blue / Jade Mint / Amber Coral / Joy-Con Red) w `web/src/styles/tokens.css`, `01-base-topbar.css`, `student_sidebar.rs` oraz `teacher_sidebar.rs`.
- **Poprzednie wydanie (`v4.2.4`):** usunięcie pozostałości po 6 starych pływających pigułkach w `student_hud.rs` (redukcja kodu `-1626` linii), usunięcie martwych plików (`MIGRATION_MAP.md`, `tests/studio_ui_smoke.mjs`, `.gemini/skills/tablica-standards/SKILL.md`), rozszerzenie `.antigravityignore` (`Cargo.lock`, `web/package-lock.json`, `docs/archive/`, `*.map`).
- **Poprzednie wydanie (`v4.2.3`):** naprawa przycisku „Aktualizuj teraz” (`self_updater.rs`: timeout 15s, 3 próby retry na błędy sieci/5xx, blokada współbieżnego `applying` z resetem przy błędzie; `web/src/main.ts`: natychmiastowy feedback „Pobieranie...”, toast i debounce).
- **Poprzednie wydanie (`v4.2.1`):** podgląd ekranu w wąskim oknie (`<= 340 px`), pole `screen_blanked: bool` w protokole, status „Ekran wygaszony” zamiast fałszywego `offline`, `SetThreadExecutionState` w usłudze agenta.
- **Poprzednie kluczowe zmiany:**
  - `v4.2.0` / `v8.6`: Student Tactile AppBar Sidebar (`crates/agent/src/helper/student_sidebar.rs`, `tiny-skia = "0.11"`).
  - Refaktoryzacja jakości (4 etapy): Biome + Vitest w `qa-gate.ps1`, wspólny `icon_gen.rs`, podział testów integracyjnych i `teacher.css`, test kontraktu `crates/protocol/tests/ts_contract.rs`.
  - Optymalizacja środowiska AI (2026-12-23): `GEMINI.md` odchudzony, procedura release wydzielona do `.agents/skills/tablica-release/SKILL.md`, aktywny hook `.agents/hooks.json` (`tablica_check.js`).
  - Audyt jakości (2026-12-23): `0` `.unwrap()`/`.expect()` w kodzie produkcyjnym Rust (wszystkie 259 `.expect()` tylko w testach), migracja `web/biome.json` (usunięte `DEPRECATED`), `QA GATE: ALL PASS`.
  - Sidebary (2026-12-23): ulepszony sidebar ucznia (`student_sidebar.rs` — wskaźnik aktywnego stanu, etykiety przycisków; `student_hud.rs` — przeniesienie `RegisterHotKey`/`UnregisterHotKey`/`KillTimer` na `sidebar_hwnd`, obsługa `WM_DPICHANGED` i `WM_HOTKEY`). Dodany natywny dokowany sidebar nauczyciela (`crates/server/src/teacher_sidebar.rs`, `tiny-skia`, AppBar `ABE_RIGHT`: Panel/online, Ręce, Blokada wszystkich, Demo, WWW, zwijanie) podpięty w `crates/server/src/main.rs` (flagi `--no-sidebar` / `TABLICA_NO_SIDEBAR`).

## Aktywne ustalenia i zgody
- **Stała zgoda na release:** Po każdej nietrywialnej zmianie w `crates/` lub `web/` uruchamiaj pełny pipeline z `.agents/skills/tablica-release/SKILL.md` (`qa-gate.ps1` → `build-release.ps1` → `SHA256SUMS.txt` → `git push` → `gh release create` do `wersadamon-ops/Tablica-Releases` → czyszczenie starego procesu `TablicaNauczyciel.exe`).
- **Autonomia bez zbędnych pytań (2026-12-24):** Nie pytać użytkownika o oczywiste kroki techniczne (np. zbudowanie brakującego `AsystentUcznia.exe` czy uruchomienie release po `QA GATE: ALL PASS`) — wykonywać je od razu.
- **Start ze skrótu:** `TablicaNauczyciel.exe` przy starcie ze skrótu sprawdza aktualizację i bezpiecznie przejmuje starszy proces.

## Do sprawdzenia na kolejną sesję
- Po zamknięciu starego `TablicaNauczyciel.exe` i uruchomieniu instalatora sprawdzić w logach połączenie `laptop_nto1ht6d` w hotspocie `172.20.10.0/28`.
