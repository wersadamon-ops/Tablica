# Architektura projektu: Tablica (v4.1.0)

## Moduły workspace
- `crates/protocol` (`tablica-protocol`): wspólne typy komunikatów JSON (`snake_case`), ramki binarne i kodek głosu.
- `crates/agent` (`tablica-agent` / `TablicaUczen.exe`): usługa + helper Win32 w jednym pliku (HUD ucznia, ankiety, meldunek, oddawanie prac, klient WebSocket).
- `crates/server` (`tablica-server` / `TablicaNauczyciel.exe`): serwer HTTP/WS, osadzony frontend `web/dist`, persystencja w `data/`, streamer PKZIP.
- `web/`: frontend nauczyciela i moderatora (Vite MPA + ścisły TypeScript).

## Kanały WebSocket i protokół binarny
- **Dual-channel wideo**:
  - Agent → Serwer: `/ws/agent/video` (ramka binarna `0x02`)
  - Serwer → Nauczyciel: `/ws/teacher/video` (ramka binarna `0x01`)
  - Sterowanie bez blokowania: `/ws/agent` i `/ws/teacher?video=separate`
- **Głos**: ramka binarna `0x03` (G.711 μ-law, 16 kHz).

## Zasady jakości
- `0` wywołań `.unwrap()` / `.expect()` poza `#[cfg(test)]` w `crates/server/src` i `crates/agent/src`.
- `0` typu `any` w `web/src`.
- Bramka QA: `powershell -ExecutionPolicy Bypass -File scripts/qa-gate.ps1`.
