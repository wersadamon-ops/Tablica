# Reguły projektu Tablica

- **Bramka QA:** Po każdej nietrywialnej zmianie w `crates/` lub `web/` uruchom:
  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1
  ```
  (przy długim wyjściu uruchamiaj przez `ctx_execute` z `context-mode`).
- **Release (Progressive Disclosure):** Po każdej nietrywialnej zmianie w `crates/` lub `web/` wykonaj pełny pipeline wydania opisany w skillu [tablica-release](file:///C:/Users/Damian/Desktop/Antigravity/Tablica/.agents/skills/tablica-release/SKILL.md) (stała zgoda użytkownika na `git push` i `gh release create` po `QA GATE: ALL PASS`).
- **Zasada startu ze skrótu:** `TablicaNauczyciel.exe` przy uruchomieniu ze skrótu (nawet gdy w tle działa starszy proces) najpierw sprawdza dostępność nowszej wersji i przeprowadza auto-aktualizację z bezpiecznym przejęciem starego procesu.
- **Reguła 2 prób:** Maksymalnie 2 celowane próby naprawy tego samego błędu bez postępu — potem zatrzymaj pętlę, zdiagnozuj przyczynę źródłową i zaraportuj blokadę.
- **Pętla samouczenia (Post-Mortem):** Każda naprawiona wpadka lub poprawka użytkownika kończy się testem regresyjnym, 1 linijką w `GEMINI.md` albo wpisem w `.agents/skills/tablica-release/references/post-mortem.md`.
