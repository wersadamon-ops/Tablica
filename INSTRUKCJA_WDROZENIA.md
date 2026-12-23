# Instrukcja Wdrożenia — Tablica RMM v4.0.0 (Pracownia 20+ stanowisk Windows 11)

Cały system w wersji **v4.0.0** składa się dokładnie z **2 samodzielnych plików wykonywalnych** w folderze `dist/`:

- `TablicaNauczyciel.exe` — komputer nauczyciela (serwer HTTPS/WSS + osadzony panel TypeScript `web/dist` + osadzony instalator ucznia + przechwytywanie ekranu do Pokazu/Demo Pro).
- `TablicaUczen.exe` — komputer ucznia (jedna zunifikowana binarka: instalator, usługa systemowa `TablicaLabAgent` oraz pomocnik sesji pulpitu `--helper` bez żadnych zależności zewnętrznych).

---

## Nowości i architektura v4.0.0 dla pracowni 20+ stanowisk

- **Dual-Channel Video & Zero-Block Control**: ciężkie ramki ekranu biegną osobnymi kanałami binarnymi (`/ws/agent/video` `0x02` → `/ws/teacher/video` `0x01`), dzięki czemu kliknięcia blokady ekranu, tryb sprawdzianu, reset sali, terminale i zgłoszenia rąk działają natychmiastowo nawet przy 25–100 podłączonych komputerach.
- **Siatka `<canvas>` bez wycieków pamięci**: podgląd klasy renderuje klatki przez `createImageBitmap` + `bitmap.close()`, z automatycznym zwalnianiem pamięci poza widokiem (`IntersectionObserver`) i wyciszeniem agentów poza kadrem.
- **Zunifikowany agent `TablicaUczen.exe` (< 10 MB)**: wspólna binarka dla usługi `SYSTEM` i procesu pomocniczego użytkownika z adaptacyjnym przechwytywaniem DXGI Desktop Duplication (sprzętowy kursor + automatyczny backoff FPS/jakości przy obciążeniu) i wspólnym kodekiem kafelkowym `TDT1`.
- **Panel Moderatora (`/moderator`) i transmisja głosu**: wyznaczeni uczniowie/asystenci mogą pomagać innym przez izolowaną sesję `/moderator` (kolejka rąk, strzałki wskazujące, czat), a nauczyciel może nadawać głos na żywo (16 kHz G.711 μ-law `0x03`).

---

## Uruchomienie i wdrożenie w 3 krokach

1. **Komputer nauczyciela:**
   Uruchom **`TablicaNauczyciel.exe`** jako Administrator (serwer automatycznie doda reguły Zapory Windows dla TCP `4500`, UDP `45454` oraz TCP `4502` dla LAN Demo Relay na profilu Prywatnym i Publicznym). Przeglądarka otworzy się automatycznie pod adresem `http://127.0.0.1:4501`. Zaloguj się hasłem startowym **`admin123`** (lub wartością zmiennej `TABLICA_PASSWORD`).

2. **Pobranie sparowanego instalatora ucznia:**
   W panelu nauczyciela kliknij przycisk **`+ Dodaj ucznia`**, wybierz tryb sieci (**LAN + Tailscale**, **tylko LAN** lub **tylko Tailscale**) i kliknij **`Pobierz TablicaUczen.exe`**. Pobrany plik `TablicaUczen-Instalator.exe` ma już zaszyty adres nauczyciela, klucz parowania `PSK` oraz odcisk SHA-256 certyfikatu TLS.
   *(Alternatywnie, jeśli pracujesz z folderem `dist/` z już wygenerowanym `dist\data\server.toml`, skrypt `build-release.ps1` automatycznie tworzy gotowy, sparowany `dist\TablicaUczen-Instalator.exe`.)*

3. **Wdrożenie na 20+ stanowiskach uczniowskich Windows 11:**
   Skopiuj pobrany plik `TablicaUczen-Instalator.exe` na udział sieciowy (np. `\\NAUCZYCIEL\udostepnione\TablicaUczen-Instalator.exe`) lub pendrive i uruchom na każdym stanowisku:
   - **Interaktywnie (2x klik + UAC):** okno postępu samo przeprowadzi instalację.
   - **Masowo / zdalnie (PowerShell / GPO / Intune / PsExec jako Administrator):**
     ```powershell
     .\TablicaUczen-Instalator.exe --install
     ```
   Instalator automatycznie:
   - skopiuje oczyszczoną binarkę do `C:\Program Files\LabAgent\TablicaUczen.exe`,
   - zapisze zaszyfrowaną konfigurację w `C:\ProgramData\TablicaLabAgent\config.toml` (NTFS ACL wyłącznie dla `SYSTEM` i `Administrators`),
   - doda reguły Zapory Windows i wykluczenia Microsoft Defender (gdy nie blokuje ich *Tamper Protection*),
   - zarejestruje i uruchomi usługę **`TablicaLabAgent`** z automatycznym restartem (`sc failure`) oraz zadanie watchdog **`TablicaLabAgentWatchdog`**.

---

## Wymagania sieciowe (Zapora Windows / VLAN szkolny)

| Port / Protokół | Kierunek | Rola |
|---|---|---|
| **TCP `4500`** | Uczniowie → Nauczyciel | Główny kanał WSS (`/ws/agent`, `/ws/agent/video`) i pobieranie OTA (`/api/ota/download/*`) |
| **TCP `4501`** | Localhost (`127.0.0.1`) | Panel HTTP nauczyciela (opcjonalnie dla moderatorów w sieci przez HTTPS `4500`) |
| **UDP `45454`** | Nauczyciel ↔ Uczniowie | Wykrywanie stanowisk w LAN (`DiscoveryBeacon` broadcast + unicast dla podsieci `/30`..`/26`) |
| **TCP `4502`** | Uczeń Root ↔ Uczniowie Leaf | Opcjonalny LAN Demo Relay Tree przy pokazie ekranu dla >10 stanowisk |

---

## Eksploatacja i wskazówki dla Windows 11

- **Zamrażanie dysków (*Deep Freeze*, *Reboot Restore Rx*, *Shadow Defender*, *UWF*):** przed instalacją `TablicaUczen.exe` jednorazowo odmroź dysk, zainstaluj agenta (upewniając się, że stanowisko połączyło się z serwerem), a następnie zamroź dysk ponownie.
- **Ochrona przed naruszeniami (Tamper Protection) w Windows 11:** jeśli jest aktywna, dodaj ręcznie lub przez GPO wykluczenie Microsoft Defender dla folderu `C:\Program Files\LabAgent` oraz `C:\ProgramData\TablicaLabAgent`.
- **Ograniczenie przepustowości przy 20+ komputerach:** użyj przełącznika **`Podgląd: WŁ./WYŁ.`** w górnym pasku, gdy prowadzisz wykład i nie potrzebujesz podglądu kafelków — kanał `/ws/teacher/video` wycisza wtedy strumienie wszystkich agentów do `0 KB/s`.
- **Aktualizacje OTA całej pracowni:** kliknij ikonę aktualizacji (**OTA**) w panelu nauczyciela — `TablicaNauczyciel.exe` bezpiecznie zaktualizuje wszystkie stanowiska przez HTTPS po weryfikacji `X-Tablica-Psk` i sumy SHA-256.
- **Awaryjne odblokowanie ekranu ucznia:** z panelu nauczyciela (lub przycisk **`Reset sali`**), automatycznie po ~30 s utraty połączenia z serwerem albo lokalnym skrótem **`Ctrl + Alt + Shift + U`** (jeśli ustawiono PIN).
- **Deinstalacja ze stanowiska ucznia (jako Administrator):**
  ```powershell
  "C:\Program Files\LabAgent\TablicaUczen.exe" --uninstall
  ```

---

## Budowanie paczki `dist/` ze źródeł (v4.0.0)

Wymagania na maszynie budującej (Windows 11): **Node.js 20+ / npm**, **Rust toolchain (MSVC lub MinGW)** oraz WinLibs/GCC jeśli używany jest target `x86_64-pc-windows-gnu`.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\installer\build-release.ps1
```

Skrypt automatycznie:
1. Przebuduje frontend TypeScript (`web/` → `web/dist/`) z kontrolą `tsc --noEmit` i `npm run build`.
2. Zbuduje zunifikowanego agenta `tablica-agent` (`target\release\TablicaUczen.exe`).
3. Zbuduje serwer `tablica-server` z osadzonym agentem oraz `web/dist` (`target\release\TablicaNauczyciel.exe`).
4. Skopiuje binaria do `dist/` (zachowując istniejący plik `dist\data\server.toml`), wyeksportuje sparowany `dist\TablicaUczen-Instalator.exe` i wypisze tabelę rozmiarów oraz sum `SHA-256`.
