# Tablica RMM — Mapa Migracji v3.1.2 → v4.0.0 (`MIGRATION_MAP.md`)

Dokument mapuje 100% istniejących funkcji, kontraktów sieciowych, modułów agenta i interfejsu WWW podczas migracji do architektury v4.0.0.

---

## 1. Struktura Workspace (v3.1.2 → v4.0.0)

| Stary element (v3.1.2) | Nowy element (v4.0.0) | Rola / Uwagi |
|---|---|---|
| `crates/shared` (`tablica-shared`) | `crates/protocol` (`tablica-protocol`) | Kanoniczne typy, kryptografia, kodeki, binarne ramki wideo (`video_frame.rs`), zdarzenia WS (`ws_events.rs`). |
| `crates/agent-service` + `crates/agent-helper` | `crates/agent` (`tablica-agent`, binarka `TablicaUczen`) | Skonsolidowany agent: `src/main.rs`, `src/lib.rs`, `src/service/*`, `src/helper/*`, `build.rs` (4.0.0.0). |
| `crates/server` (`tablica-server`, binarka `TablicaNauczyciel`) | `crates/server` (`tablica-server`) | Przepięty na `tablica-protocol` oraz osadzony frontend `web/dist` (`rust-embed`). |
| `web-ui/` (Vanilla JS ESM) | `web/` (Vite MPA + ścisły TypeScript) | `web-ui/` zachowane tymczasowo jako referencja read-only dla Fazy 2. |

---

## 2. Endpointy REST (`/api/*`)

### 2.1. Publiczne (bez sesji / własna autoryzacja)
| Metoda | Ścieżka | Handler (`crates/server/src/routes/`) | Opis / DTO |
|---|---|---|---|
| `GET` | `/api/auth/me` | `auth::auth_me` | Sprawdza cookie `tablica_session` → `200 { authenticated: true, user }` lub `401 { authenticated: false }`. |
| `POST` | `/api/auth/login` | `auth::auth_login` | Body: `{ password }`. Ustawia cookie `tablica_session` (`HttpOnly; SameSite=Strict`) → `{ ok, user }`. |
| `POST` | `/api/auth/logout` | `auth::auth_logout` | Czyści cookie `tablica_session` → `{ ok: true }`. |
| `POST` | `/api/moderator/auth` | `moderator::post_moderator_auth` | Body: `{ token }`. Weryfikuje token moderatora, ustawia cookie `tablica_mod_session` → `{ ok, station_id, name }`. |
| `POST` | `/api/moderator/logout` | `moderator::post_moderator_logout` | Czyści cookie `tablica_mod_session` → `{ ok: true }`. |
| `GET` | `/api/ota/download/:component` | `ota::get_ota_download` | Nagłówek `X-Tablica-Psk`. Komponenty: `agent`, `service`, `helper`. Zwraca binarkę + `X-Tablica-Sha256`. |

### 2.2. Chronione sesją Nauczyciela (`require_teacher_middleware`)
| Metoda | Ścieżka | Handler | Opis / DTO |
|---|---|---|---|
| `GET` | `/api/state` | `auth::get_state` | Pełny stan sali (`stations`, `layout`, `macros`, `quick_apps`, `collected_batches`, `watched_station_id`, `lesson_steps`, `voice_active`, `classroom_mode`, `active_teachers`, `server_version`, `frames`). |
| `GET` | `/api/pairing` | `auth::get_pairing` | Dane parowania: `psk`, `cert_sha256`, `tls_port`, `local_ui_port`, `udp_port`, `teacher_host`, `lan_ips`, `tailscale_ips`, `install_command_lan`, `install_command_tailscale`, `agent_download_available`, `download_agent_url`. |
| `GET` | `/api/pairing/download-agent` | `auth::get_pairing_download_agent` | Query `?mode=both\|lan\|tailscale`. Zwraca `TablicaUczen-Instalator.exe` z dopisanym embedded configiem. |
| `POST` | `/api/layout` | `stations::post_layout` | Body: `ClassroomLayout` (`rows`, `cols`, `placements`) → zwalidowany `ClassroomLayout`. |
| `GET` | `/api/macros` | `stations::get_macros` | Lista `MacroPreset[]`. |
| `POST` | `/api/macros` | `stations::post_macro` | Tworzy/aktualizuje makro (`id?`, `name`, `icon?`, `category?`, `description?`, `context`, `shell`, `script`) → `{ ok, macro, macros }`. |
| `DELETE` | `/api/macros/:id` | `stations::delete_macro` | Usuwa makro po ID → `{ ok, macros }`. |
| `POST` | `/api/shell/run` | `stations::post_shell_run` | `{ station_ids?, all?, context, shell, script, timeout_secs? }` → `{ ok, count, sent_count, dispatched }`. |
| `POST` | `/api/lock` | `policies::post_lock` | `{ station_ids?, all?, active, message? }` → `{ ok, count, sent_count }`. |
| `POST` | `/api/content-block` | `policies::post_content_block` | `{ station_ids?, all?, active }` → `{ ok, active, count, sent_count, outdated_stations }`. |
| `POST` | `/api/exam-block` / `/api/exam-mode` | `policies::post_exam_mode` | `{ station_ids?, all?, active }` → `{ ok, active, count, sent_count }`. |
| `POST` | `/api/classroom-mode` | `policies::post_classroom_mode` | `{ mode: ClassroomMode, message? }` → `{ ok, mode, count, sent_count, demo?, outdated_stations }`. |
| `POST` | `/api/audio-mute` | `policies::post_audio_mute` | `{ station_ids?, all?, muted }` → `{ ok, muted, count, sent_count, outdated_stations }`. |
| `POST` | `/api/reset-room` | `policies::post_reset_room` | `{ close_browsers? }` → atomowy powrót do `Work` + domyślnych polityk → `{ ok, mode, lesson_steps, count, sent_count }`. |
| `POST` | `/api/personalization-policy` | `policies::post_personalization_policy` | `{ station_ids?, all?, locked }` → `{ ok, locked, count, sent_count }`. |
| `POST` | `/api/file-lock` | `policies::post_file_lock` | `{ station_ids?, all?, active }` → `{ ok, active, count, sent_count }`. |
| `POST` | `/api/lesson-steps` | `policies::post_lesson_steps` | `{ active, title?, steps?, current_step?, station_ids?, all? }` → `{ ok, lesson_steps, count, sent_count, outdated_stations }`. |
| `POST` | `/api/voice` | `policies::post_voice` | `{ station_ids?, all?, active }` → `{ ok, active, count, sent_count, outdated_stations }`. |
| `POST` | `/api/hand` | `stations::post_hand` | `{ station_ids?, all?, raised? }` → `{ ok, raised, count, sent_count }`. |
| `POST` | `/api/message` | `stations::post_message` | `{ station_ids?, all?, message, duration_secs?, clear_hand? }` → `{ ok, count, sent_count, duration_secs }`. |
| `POST` | `/api/launch` | `stations::post_launch` | `{ station_ids?, all?, kind?, target }` → `{ ok, kind, target, count, sent_count }`. |
| `POST` | `/api/wol` | `stations::post_wol` | `{ station_ids?, all? }` → `{ ok, sent_count, woken_stations, missing_mac_stations }`. |
| `POST` | `/api/demo` | `demo::post_demo` | `{ station_ids?, all?, active }` → `{ ok, active, count, sent_count, demo_pro_count?, relay_roots?, relay_leaves?, relay_direct?, outdated_stations? }`. |
| `POST` | `/api/power` | `stations::post_power` | `{ station_ids?, all?, action: PowerKind, delay_secs? }` → `{ ok, count, sent_count }`. |
| `POST` | `/api/files/send` | `files::post_files_send` | Multipart (`file`, `station_ids`, `all`, `destination`, `custom_path`, `open_after`, `file_name`) lub JSON (`bytes_base64` / `data_base64`) → `{ ok, file_name, count, sent_count, dispatched }`. |
| `POST` | `/api/files/collect` | `files::post_files_collect` | `{ station_ids?, all?, batch_folder?, source_subpath? }` → `{ ok, batch_folder, count, sent_count, dispatched }`. |
| `GET` | `/api/collected/:batch/:file` | `files::get_collected_file` | Pobieranie zebranego pliku z zabezpieczeniem Path Traversal. |
| `POST` | `/api/ota/trigger` | `ota::post_ota_trigger` | `{ station_ids?, version?, base_url? }` → `{ ok, mode, version, service_sha256, helper_sha256, count, sent_count, stations }`. |
| `POST` | `/api/moderator` | `moderator::post_set_moderator` | `{ station_id, active, open_now? }` → `{ ok, station_id, active, panel_url }`. |
| `GET` | `/api/chat/:station_id` | `moderator::get_chat_history` | `{ ok, station_id, messages }`. |
| `POST` | `/api/chat/send` | `moderator::post_teacher_chat_send` | `{ station_ids?, all?, text, show_toast? }` → `{ ok, count, messages }`. |
| `POST` | `/api/chat/read` | `moderator::post_chat_mark_read` | `{ station_id }` → `{ ok, station_id }`. |
| `POST` | `/api/pointer/arrow` | `moderator::post_teacher_arrow` | `{ station_id, from_x, from_y, to_x, to_y, label?, color?, duration_secs? }` → `{ ok, arrow }`. |
| `POST` | `/api/pointer/clear` | `moderator::post_teacher_clear_arrows` | `{ station_id }` → `{ ok, station_id }`. |

### 2.3. Chronione sesją Moderatora (`require_moderator_middleware`)
| Metoda | Ścieżka | Handler | Opis / DTO |
|---|---|---|---|
| `GET` | `/api/moderator/me` | `moderator::get_moderator_me` | `{ authenticated: true, station_id, name }`. |
| `GET` | `/api/moderator/state` | `moderator::get_moderator_state` | Okrojony `ModeratorSnapshot` (bez IP, MAC, wersji, metryk systemowych). |
| `GET` | `/api/moderator/chat/:station_id` | `moderator::get_moderator_chat_history` | `{ ok, station_id, messages }`. |
| `POST` | `/api/moderator/chat/send` | `moderator::post_moderator_chat_send` | `{ station_ids?, all?, text, show_toast? }` → `{ ok, count, messages }`. |
| `POST` | `/api/moderator/chat/read` | `moderator::post_moderator_chat_read` | `{ station_id }` → `{ ok, station_id }`. |
| `POST` | `/api/moderator/hand` | `moderator::post_moderator_lower_hand` | `{ station_id }` → `{ ok, station_id, raised: false }`. |
| `POST` | `/api/moderator/pointer/arrow` | `moderator::post_moderator_arrow` | `{ station_id, from_x, from_y, to_x, to_y, label?, color?, duration_secs? }` → `{ ok, arrow }`. |
| `POST` | `/api/moderator/pointer/clear` | `moderator::post_moderator_clear_arrows` | `{ station_id }` → `{ ok, station_id }`. |

---

## 3. Kanały WebSocket (`/ws/*`) i Protokół Binarny

### 3.1. Istniejące i nowe (v4.0 Dual-Channel Video) kanały WebSocket
| Kanał | Kierunek / Format | Opis |
|---|---|---|
| `/ws/agent` | Agent ↔ Serwer (Binary MessagePack) | Kanał sterowania, autoryzacji HMAC, telemetrii, powłoki, plików, Demo Pro i legacy klatek `AgentMessage::ScreenFrame`. |
| `/ws/agent/video` *(v4.0 kontrakt)* | Agent → Serwer (Binary `0x02`) | Dedykowany binarny kanał wideo dla odseparowania ciężkich klatek ekranu od kanału sterowania; autoryzacja przez `AgentMessage::VideoAuth { station_id, video_token }` z `ServerCommand::AuthResult.video_token`. |
| `/ws/teacher` | Serwer ↔ Panel Nauczyciela (JSON + Binary `0x01`/`0x03`) | Komendy `TeacherWsCommand` (JSON), zdarzenia `TeacherWsEvent` (JSON), klatki ekranu (`0x01`), pakiety głosu (`0x03`, μ-law 16 kHz). Query `?preview=off`. |
| `/ws/teacher/video` *(v4.0 kontrakt)* | Serwer → Panel Nauczyciela (Binary `0x01`) | Dedykowany binarny strumień wideo dla UI v4.0 (zero-copy `Bytes`, nagłówek 8B + `sid_utf8` + payload). |
| `/ws/moderator` | Serwer ↔ Panel Moderatora (JSON + Binary `0x01`) | Zdarzenia `ModeratorWsEvent` (`snapshot`, `station_upsert`, `station_offline`, `chat_message`, `moderator_revoked`), komenda `ModeratorWsCommand::WatchStation`, binarne klatki `0x01` filtrowane wyłącznie dla `watched_station_id`. |

### 3.2. Nagłówki binarne (`crates/protocol/src/video_frame.rs`, `voice_codec.rs`)
- **Teacher Video Frame (`0x01`)**: `[0x01, fmt (0=Jpeg, 1=WebP, 2=TileDelta), w_lo, w_hi, h_lo, h_hi, flags (bit0=keyframe), sid_len]` + `sid_utf8` + `payload`.
- **Agent Video Frame (`0x02`)**: `[0x02, fmt (0=Jpeg, 1=WebP, 2=TileDelta), w_lo, w_hi, h_lo, h_hi, flags (bit0=keyframe), 0x00]` + `payload`.
- **Voice Audio Frame (`0x03`, `VOICE_PACKET_MAGIC` w `voice_codec.rs`)**: `[0x03, codec (0x01=μ-law), seq_lo, seq_hi, sample_rate_lo, sample_rate_hi, len_lo, len_hi]` + `ulaw_payload` (max 4096 B). *(Uwaga: w `voice_codec.rs` oraz `ws_teacher.rs` kanoniczny magic bajt to `0x03`.)*

### 3.3. Typy wiadomości (`crates/protocol/src/{protocol.rs, ws_events.rs}`)
- **`AgentMessage`** (10 istniejących + 1 nowy v4.0): `Auth`, `VideoAuth` *(v4.0)*, `Telemetry`, `ScreenFrame`, `ShellOutput`, `FileTransferStatus`, `CollectedFiles`, `UpdateStatus`, `DemoRelayState`, `StudentChatMessage`, `Pong`.
- **`ServerCommand`** (30 wariantów): `AuthResult` *(rozszerzony o `#[serde(default)] video_token: Option<String>`)*, `RunShell`, `SetScreenStream`, `InjectInput`, `SendFile`, `CollectFiles`, `SetLockScreen`, `SetContentBlock`, `SetExamMode`, `SetAudioMute`, `SetHandRaised`, `SetHandQueueStatus`, `ShowMessage`, `LaunchTarget`, `SetDemoMode`, `DemoFrame`, `DemoTiles`, `DemoCursor`, `ConfigureDemoRelay`, `TriggerUpdate`, `PowerAction`, `SetPersonalizationPolicy`, `SetFileLock`, `SetLessonSteps`, `SetVoiceActive`, `VoiceAudio`, `SetModeratorStatus`, `DeliverChatMessage`, `ShowScreenArrow`, `ClearScreenArrows`, `Ping`.
- **`TeacherWsCommand`**: `WatchStation { station_id }`, `SetVisibleStations { station_ids }`, `InjectInput { station_id, event }`.
- **`TeacherWsEvent`**: `Snapshot`, `StationUpsert`, `StationOffline`, `ScreenFrame`, `ShellOutput`, `FileTransferStatus`, `CollectedFiles`, `UpdateStatus`, `LayoutUpdated`, `MacrosUpdated`, `LessonStepsUpdated`, `ClassroomModeUpdated`, `ChatMessage`, `ChatHistory`, `ModeratorStatusChanged`.
- **`ModeratorWsCommand`**: `WatchStation { station_id }`.
- **`ModeratorWsEvent`**: `Snapshot`, `StationUpsert`, `StationOffline`, `ChatMessage`, `ModeratorRevoked`.

---

## 4. Moduły Agenta (`crates/agent`)

### 4.1. Warstwa Usługi (`crates/agent/src/service/`, dawniej `agent-service`)
| Moduł | Funkcjonalność |
|---|---|
| `config` | Ładowanie `C:\ProgramData\TablicaLabAgent\config.toml`, CLI overrides, generowanie kandydackich URL `wss://`. |
| `ws_client` + UDP discovery | Klient WSS (`tokio-tungstenite` + `rustls` z pinowaniem certyfikatu SHA-256), nasłuch UDP discovery (`45454`), HMAC auth, dispatch komend, telemetria, wideo/Demo/głos. |
| `pipe_server` | Asynchroniczny serwer Named Pipe (`\\.\pipe\TablicaLabAgent_IPC_v1`) z SDDL (`SY`/`BA`/`AU`) i autoryzacją `TABLICA_PIPE_SECRET`; kanały `LatestSlot` bez zapychania kolejki. |
| `win32_session` | Wykrywanie aktywnej sesji konsoli WTS (`WTSGetActiveConsoleSessionId`), uruchamianie `TablicaUczen.exe --helper` w sesji użytkownika z tokenem WTS, akcje zasilania (`Shutdown`, `Restart`, `Logoff`). |
| `content_blocker` | Natywna blokada YT/gier oraz tryb sprawdzianu (`ExamMode`): polityki Chrome/Edge/Brave/Firefox (`URLBlocklist`, DoH off, QUIC off), Windows NRPT (`DnsPolicyConfig`), plik `hosts`, terminowanie procesów gier/AI/NetworkService. |
| `file_lock_policy` | Ochrona plików uczniów (NTFS ACL na katalogach profilu z wyjątkiem nowych/tymczasowych nazw + watcher w tle). |
| `personalization_policy` | Wymuszanie jasnego motywu, generowanie granatowej tapety BMP i czarnych kursorów, blokady rejestru HKLM/HKU. |
| `demo_relay` | Kontroler dystrybucji LAN Relay Tree (Root/Leaf/Direct) przez gniazda TCP dla `DemoTiles` i `DemoCursor`. |
| `shell_exec` | Wykonywanie skryptów PowerShell (`-EncodedCommand` UTF-16LE + UTF-8 output) i CMD w kontekście `SYSTEM` ze strumieniowaniem `ShellOutput`. |
| `self_installer` | Instalacja/deinstalacja usługi Windows `TablicaLabAgent`, harmonogram watchdog (`TablicaLabAgentWatchdog`), podnoszenie UAC, odczyt osadzonej konfiguracji (`embedded_config`), okno postępu (`InstallerProgressWindow`). |
| `updater` | Atomowe pobieranie OTA przez HTTPS z weryfikacją `X-Tablica-Psk` i SHA-256, staging `.new.exe` i odłączony skrypt podmiany usługi. |

### 4.2. Warstwa Sesji Pulpitu (`crates/agent/src/helper/`, dawniej `agent-helper`)
| Moduł | Funkcjonalność |
|---|---|
| `dxgi_capture` | Sprzętowy DXGI Desktop Duplication (`IDXGIOutputDuplication`) z fallbackiem GDI `BitBlt` (`PersistentGdiSurface`), wykrywanie wielomonitorowe, kodowanie JPEG/WebP (Grid) oraz hybrydowe `TDT1` `TileDelta` (Focus), rysowanie kursora z wyciszeniem przy zdalnym `SendInput`. |
| `input_control` | Wstrzykiwanie myszy (ruch znormalizowany, przyciski, rolka) i klawiatury (`VK_*`, `Unicode` text input) przez Win32 `SendInput`. |
| `lock_overlay` | Pełnoekranowa nakładka blokady ekranu (z opcją PIN awaryjnego) oraz trybu Pokazu ekranu nauczyciela (renderowanie `DemoFrame` JPEG, `DemoTiles` TDT1 i `DemoCursor`). |
| `student_hud` | Pływająca kapsuła ucznia: przycisk podniesienia ręki + notatka, pozycja w kolejce FIFO, powiadomienia toast od nauczyciela, przypinany panel „Instrukcja krok po kroku”, przycisk czatu z licznikiem nieprzeczytanych, badge i skrót panelu Moderatora. |
| `student_chat` | Natywne okno Win32 dwukierunkowego czatu ucznia z nauczycielem i moderatorem. |
| `screen_pointer` | Warstwowa nakładka przezroczysta rysująca animowane strzałki wskazujące (`ScreenArrow`) z etykietą. |
| `voice_player` | Dekoder G.711 μ-law 16 kHz + odtwarzacz audio Win32 (`waveOut`) z buforowaniem ramek i wymuszaniem odciszania przy transmisji. |
| `content_guard` | Strażnik okien/kart i procesów w sesji użytkownika dla `ContentBlock` i `ExamMode`. |
| `user_ops` | Operacje w sesji użytkownika: Core Audio (`IAudioEndpointVolume` mute), czyszczenie schowka, tytuł okna pierwszoplanowego, zapisywanie i zbieranie plików ucznia (Desktop/Custom z ochroną przed traversalem), `launch_user_target`, `run_user_shell`, synchronizacja personalizacji HKCU. |

---

## 5. Moduły Web UI (`web-ui/` → `web/` w Fazie 2)

### 5.1. Panel Nauczyciela (`web-ui/index.html`, `app.js`, `js/*.js`)
| Moduł | Funkcjonalność |
|---|---|
| `state.js` | Stan aplikacji (sesja, snapshot, zaznaczenie, tryb mapy ławek, klatki, referencje kart DOM, kolejka renderowania Focus, stan audio/mikrofonu, draft kroków, słownik `els`). |
| `utils.js` | `apiFetch`/`apiGet`/`apiPost`/`apiDelete`, obsługa 401 (`switchToAuthScreen`), toasty, ikony SVG (`SVG_SHAPES`), konwersja Base64, schowek, pluralizacja. |
| `ws.js` | Połączenie `/ws/teacher` z auto-reconnect (backoff 1s..10s), `?preview=off`, obsługa binarnych ramek `0x01` i wszystkich zdarzeń `TeacherWsEvent`, `applySnapshot`, `handleStationUpdate`. |
| `grid.js` | Siatka stanowisk + tryb mapy ławek (drag & drop `DeskSlot`), selekcja ramką (marquee), wybieranie wierszami, Viewport Culling (`IntersectionObserver` → `set_visible_stations`), kafelki z podglądem, kłódką 1-klik, ręką, ostrzeżeniami RAM/CPU, menu kontekstowym (Focus, Terminal, Czat, Lock, Moderator, Demo, Audio, Reset). |
| `focus.js` | Modal Focus: renderowanie klatek JPEG/WebP/TDT1 `TileDelta` na `<canvas>`, zdalne sterowanie myszą/klawiaturą (`SendInput`), rysowanie strzałek wskazujących (`ScreenArrow`), panel czatu w Focus, wbudowany terminal (`SYSTEM`/`USER`, `PowerShell`/`CMD`, diagnostyka), pełny ekran + HUD. |
| `policies.js` | Tryby klasy (`Work`, `Attention`, `Demo`, `Exam`), 1-klik blokada ekranu, blokada YouTube/gier, tryb sprawdzianu, wyciszanie Core Audio, personalizacja (tryb jasny + tapeta + kursor), blokada plików NTFS, szybkie wiadomości, podniesione ręce, atomowy reset sali (`/api/reset-room`). |
| `modals.js` | Dock makr PowerShell z kategoriami i konsolą wyjścia, tworzenie/usuwanie własnych makr, dialogi: Blokada, Wiadomość, Wysyłanie pliku (plik/notatka), Zbieranie prac + pobieranie, Szybkie aplikacje i URL, Zasilanie + Wake-on-LAN, OTA + tabela wersji, Parowanie (IP LAN/Tailscale, PSK, certyfikat, pobieranie instalatora). |
| `voice_steps.js` | Transmisja głosu nauczyciela (Web Audio API resampling → 16 kHz G.711 μ-law → ramki binarne `0x03`), edytor i publikacja „Instrukcji krok po kroku”, wyzwalanie Wake-on-LAN. |
| `app.js` | Wiązanie wszystkich zdarzeń DOM, logowanie/wylogowanie, skróty klawiszowe (`Alt+1/2/3`, itp.), pauzowanie strumienia w tle (`visibilityState`), bootstrap sesji. |

### 5.2. Panel Moderatora (`web-ui/moderator.html`, `moderator.css`, `moderator.js`)
- Autoryzacja tokenem `?token=...` (`POST /api/moderator/auth` → cookie `tablica_mod_session`).
- Lista uczniów online + kolejka podniesionych rąk (`#1`, `#2`, notatka ucznia, przycisk „Pomóż”).
- Przełączanie podglądu ekranu wybranego ucznia (`/ws/moderator` → `watch_station` + binarne ramki `0x01` JPEG/WebP/TDT1).
- Wskazywanie strzałką na ekranie ucznia (`POST /api/moderator/pointer/arrow`, `/api/moderator/pointer/clear`).
- Dwukierunkowy czat z wybranym uczniem + szybkie odpowiedzi + rozsyłanie instrukcji do zaznaczonych/wszystkich uczniów.
- Opuszczanie podniesionej ręki ucznia (`POST /api/moderator/hand`).
- Obsługa odebrania roli (`moderator_revoked` lub `401` → ekran `mod-revoked-screen`).
