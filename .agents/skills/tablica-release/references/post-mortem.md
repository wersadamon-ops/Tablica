# Tablica — Post-Mortem i znane pułapki

Każda naprawiona wpadka lub poprawka użytkownika powinna trafić tutaj jako krótki wpis (problem → przyczyna → zabezpieczenie).

## Znane pułapki

1. **Stary proces `TablicaNauczyciel.exe` blokuje port po release**
   - **Zabezpieczenie:** Po publikacji release sprawdź i zakończ ewentualny stary proces `TablicaNauczyciel.exe` w tle.
2. **`dist/SHA256SUMS.txt` z BOM lub złym formatem**
   - **Zabezpieczenie:** Zawsze zapisuj jako UTF-8 bez BOM w formacie `<sha256_lower>  <FileName>` (dwie spacje) dla 4 plików binarnych z `dist\`.
3. **Rozjazd wersji między `Cargo.toml` a `project.manifest.json`**
   - **Zabezpieczenie:** Hook `.agents/hooks/tablica_check.js` automatycznie porównuje oba pliki po każdej ich edycji.
4. **Start ze skrótu na działającej starszej wersji**
   - **Zabezpieczenie:** `TablicaNauczyciel.exe` przy uruchomieniu ze skrótu musi najpierw sprawdzić dostępność nowszej wersji i przeprowadzić auto-aktualizację z bezpiecznym zamknięciem/przejęciem starego procesu.
