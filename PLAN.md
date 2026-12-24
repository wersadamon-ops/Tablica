# PLAN.md | wersadamon-ops/Tablica
Aktualna wersja: v4.2.3 | Gałąź robocza: chore/dual-panel-sync | Bazowy commit: 45b4440

## Stan projektu (zakończone do v4.2.3)
* `v4.2.0` / `v8.6`: Student Tactile AppBar Sidebar (`tiny-skia = "0.11"`) oraz natywny dokowany sidebar nauczyciela (`teacher_sidebar.rs`).
* `v4.2.1`: podgląd ekranu w wąskim oknie (`<= 340 px`), pole `screen_blanked: bool` w protokole, status „Ekran wygaszony” zamiast fałszywego `offline`, `SetThreadExecutionState` w usłudze agenta.
* `v4.2.3`: naprawa przycisku „Aktualizuj teraz” (`self_updater.rs`: timeout 15 s, 3 próby retry, blokada współbieżnego `applying` z resetem przy błędzie; `web/src/main.ts`: feedback „Pobieranie...”, toast i debounce).
* Refaktoryzacja i audyt jakości: Biome + Vitest w `qa-gate.ps1`, test kontraktu `ts_contract.rs`, migracja `web/biome.json`, `0` `.unwrap()`/`.expect()` w kodzie produkcyjnym Rust, procedura release w `.agents/skills/tablica-release/SKILL.md`.
* Zweryfikowane poprawki sidebarów i HUD ucznia (`student_hud.rs`, `student_sidebar.rs`, serwer, `AsystentUcznia.exe`).
* Dodano `.antigravityignore` (odcięcie buildów, binariów i logów od kontekstu agenta).
* QA GATE: ALL PASS (TypeScript, Biome, Vitest 6/6, E2E UI smoke, rustfmt, clippy, Rust tests, `web/dist` 658 KB).

## Otwarty dług i porządki (bieżąca gałąź)
* Decyzja dla `AsystentUcznia.exe` w gicie: świadomie wersjonować binarkę w repo czy zdjąć ze śledzenia (`git rm --cached`) i trzymać poza gitem.
* Decyzja dla nieśledzonych katalogów `.agents/` i `docs/`: zacommitować czy dodać do `.gitignore`.
* Synchronizacja i merge `chore/dual-panel-sync` do `main` po akceptacji.

## Następny etap (v4.3.0)
* Po zamknięciu gałęzi porządkowej: zweryfikować w logach połączenie `laptop_nto1ht6d` w hotspocie `172.20.10.0/28` oraz ustalić główny cel funkcjonalny dla `v4.3.0`.
