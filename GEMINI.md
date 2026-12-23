# Reguły projektu Tablica

- Po każdej nietrywialnej zmianie w kodzie (`crates/` lub `web/`) **zawsze** uruchom bramkę QA przed zgłoszeniem ukończenia zadania:
  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1
  ```
- Jeśli wyjście jest długie, uruchamiaj bramkę przez `ctx_execute` (`context-mode`), aby nie zaśmiecać kontekstu.
- Przed każdym budowaniem release (`installer/build-release.ps1`) po zmianach w kodzie (`crates/` lub `web/`) **zawsze** automatycznie podbij wersję (`[workspace.package].version` w `Cargo.toml` oraz `version` w `project.manifest.json`), aby panel nauczyciela wykrywał dostępną aktualizację OTA na stanowiskach uczniów.
