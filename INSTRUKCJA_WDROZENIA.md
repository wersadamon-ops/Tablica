# Instrukcja Wdrożenia — Tablica RMM v2.0 (1 + 1 plik)

Cały system składa się dokładnie z **2 samodzielnych plików wykonywalnych** w folderze `dist/`:

- `TablicaNauczyciel.exe` — komputer nauczyciela (serwer + wbudowany panel webowy + wbudowany instalator ucznia),
- `TablicaUczen.exe` — komputer ucznia (instalator, usługa systemowa `TablicaLabAgent` oraz pomocnik pulpitu w jednym pliku).

---

## Uruchomienie w 3 krokach

1. **Komputer nauczyciela:**
   Uruchom **`TablicaNauczyciel.exe`** (przepuść TCP `4500` i UDP `45454` w Zaporze Windows). Przeglądarka otworzy się automatycznie pod adresem `http://127.0.0.1:4501`. Zaloguj się hasłem startowym **`admin123`** (lub wartością zmiennej `TABLICA_PASSWORD`).

2. **Pobranie gotowego pliku ucznia:**
   W panelu kliknij niebieski przycisk **`+ Dodaj ucznia`**, a następnie **`Pobierz TablicaUczen.exe`**. Wygenerowany plik ma już zaszyty adres nauczyciela (LAN / Tailscale), klucz parowania PSK oraz odcisk certyfikatu TLS.

3. **Komputery uczniów:**
   Przenieś pobrany plik **`TablicaUczen.exe`** (np. na pendrive lub udział sieciowy), **kliknij go dwukrotnie** i zaakceptuj monit Administratora (UAC). Agent sam:
   - skopiuje oczyszczoną binarkę do `C:\Program Files\LabAgent\TablicaUczen.exe`,
   - zapisze zaszyfrowaną konfigurację w `C:\ProgramData\TablicaLabAgent\config.toml` (NTFS ACL wyłącznie dla `SYSTEM` i `Administrators`),
   - doda reguły Zapory Windows i wykluczenia Defendera,
   - zarejestruje i uruchomi usługę **`TablicaLabAgent`** z automatycznym restartem po awarii.

---

## Przydatne informacje

- **Odporność po restarcie komputerów:**
  - `TablicaUczen.exe` działa jako usługa **`TablicaLabAgent`** na koncie `NT AUTHORITY\SYSTEM` (z zależnością `Tcpip`, polityką `sc failure` oraz dodatkowym zadaniem Watchdog w Harmonogramie Zadań Windows `TablicaLabAgentWatchdog`, uruchamianym przy starcie i co 5 minut jako `SYSTEM`).
  - Symetryczny Watchdog WebSocket (Ping/Pong co 15–25 s, rozłączenie po 45 s / 75 s bezczynności) automatycznie odświeża połączenie po uśpieniu, wybudzeniu lub restarcie Wi-Fi/serwera.
  - Przy uruchomieniu `TablicaNauczyciel.exe` jako Administrator serwer automatycznie dodaje reguły Zapory Windows dla TCP `4500` i UDP `45454` na profilu Prywatnym i Publicznym (`profile=any`).
  - **Ważne w pracowniach szkolnych:** jeśli używasz programów zamrażających dysk (*Deep Freeze*, *Reboot Restore Rx*, *Shadow Defender*, *UWF*), przed instalacją `TablicaUczen.exe` jednorazowo odmroź dysk i zamroź ponownie po instalacji. Jeśli na Windows 11 aktywna jest *Ochrona przed naruszeniami (Tamper Protection)* w Windows Defender, dodaj folder `C:\Program Files\LabAgent` do wykluczeń.
- **Aktualizacje na wszystkich komputerach uczniów:** kliknij ikonę aktualizacji (OTA) w panelu nauczyciela — `TablicaNauczyciel.exe` roześle nową wersję `TablicaUczen.exe` przez HTTPS po weryfikacji SHA-256 i `X-Tablica-Psk`.
- **Awaryjne odblokowanie ekranu ucznia:** nauczyciel z panelu, automatycznie po ~30 s utraty połączenia z serwerem lub lokalny skrót **`Ctrl + Alt + Shift + U`** (jeśli ustawiono PIN).
- **Deinstalacja z komputera ucznia (jako Administrator):**
  ```powershell
  "C:\Program Files\LabAgent\TablicaUczen.exe" --uninstall
  ```
- **Budowanie własnej paczki `dist/` ze źródeł:**
  ```powershell
  powershell -ExecutionPolicy Bypass -File .\installer\build-release.ps1
  ```
