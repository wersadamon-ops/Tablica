---
name: tablica-release
description: >-
  Uruchamiaj po każdej nietrywialnej zmianie w kodzie projektu Tablica (crates/ lub web/),
  gdy trzeba przeprowadzić pełny pipeline wydania nowej wersji: bump wersji, qa-gate,
  build binarek Windows, SHA256SUMS.txt, git commit/push, GitHub Release oraz
  czyszczenie starego procesu TablicaNauczyciel.exe.
---

# Tablica Release Pipeline

> **Stała zgoda użytkownika:** Po przejściu bramki `QA GATE: ALL PASS` użytkownik udzielił stałej zgody na wykonanie `git push` na `origin/main` oraz `gh release create` do repozytorium `wersadamon-ops/Tablica-Releases` bez ponownego pytania.

> **Pułapki i historia wpadek:** Przed publikacją lub przy błędzie w release przeczytaj [references/post-mortem.md](./references/post-mortem.md).

## 5-krokowa procedura wydania

1. **Podbij wersję (spójnie w obu plikach):**
   - `[workspace.package].version` w `Cargo.toml`
   - `"version"` w `project.manifest.json`
2. **Uruchom bramkę QA** (wymagane `QA GATE: ALL PASS`; przy długim logu użyj `ctx_execute`):
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1
   ```
3. **Zbuduj binarki release:**
   ```powershell
   powershell -ExecutionPolicy Bypass -File installer/build-release.ps1
   ```
4. **Wygeneruj sumy kontrolne i opublikuj release:**
   - Wygeneruj `dist/SHA256SUMS.txt` (UTF-8 bez BOM, format `<sha256_lower>  <FileName>` dla 4 plików z `dist\`).
   - Wykonaj `git commit` oraz `git push` na `origin/main`.
   - Opublikuj GitHub Release `vX.Y.Z` do `--repo wersadamon-ops/Tablica-Releases` z wszystkimi 5 plikami z `dist\`:
     - `TablicaNauczyciel.exe`
     - `TablicaUczen.exe`
     - `TablicaNauczyciel-Instalator.exe`
     - `TablicaUczen-Instalator.exe`
     - `SHA256SUMS.txt`
5. **Posprzątaj stary proces w tle:**
   - Sprawdź uruchomione procesy `TablicaNauczyciel.exe`, zakończ ewentualną starą instancję działającą w tle i upewnij się, że nie została stara wersja blokująca lokalny port.
