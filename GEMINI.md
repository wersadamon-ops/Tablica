# Reguły projektu Tablica

- Po każdej nietrywialnej zmianie w kodzie (`crates/` lub `web/`) **zawsze** uruchom bramkę QA przed zgłoszeniem ukończenia zadania:
  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1
  ```
- Jeśli wyjście jest długie, uruchamiaj bramkę przez `ctx_execute` (`context-mode`), aby nie zaśmiecać kontekstu.
- Po każdej nietrywialnej zmianie w kodzie (`crates/` lub `web/`) **zawsze** uruchom bramkę QA **i od razu** wykonuj pełny pipeline release bez pytania o zgodę (stała zgoda użytkownika na `git push` i `gh release create` po przejściu bramki QA):
  1. Podbij wersję (`[workspace.package].version` w `Cargo.toml` oraz `version` w `project.manifest.json`).
  2. Uruchom `powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1` (wymagane `QA GATE: ALL PASS`).
  3. Zbuduj binarki `powershell -ExecutionPolicy Bypass -File installer/build-release.ps1`.
  4. Wygeneruj `dist/SHA256SUMS.txt` (UTF-8 bez BOM, `<sha256_lower>  <FileName>` dla 4 plików z `dist\`), zrób `git commit`, `git push` na `origin/main` oraz opublikuj GitHub Release `vX.Y.Z` do `--repo wersadamon-ops/Tablica-Releases` z wszystkimi 5 plikami z `dist\` (`TablicaNauczyciel.exe`, `TablicaUczen.exe`, `TablicaNauczyciel-Instalator.exe`, `TablicaUczen-Instalator.exe`, `SHA256SUMS.txt`).
