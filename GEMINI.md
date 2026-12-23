# Reguły projektu Tablica

- Po każdej nietrywialnej zmianie w kodzie (`crates/` lub `web/`) **zawsze** uruchom bramkę QA przed zgłoszeniem ukończenia zadania:
  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1
  ```
- Jeśli wyjście jest długie, uruchamiaj bramkę przez `ctx_execute` (`context-mode`), aby nie zaśmiecać kontekstu.
