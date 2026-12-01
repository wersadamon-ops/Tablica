import { appendConsoleLine } from './focus.js';
import { els, state } from './state.js';
import { apiPost, getTargetStationIds, pluralizeStations, showToast } from './utils.js';

/* --- Transmisja głosu (Mikrofon nauczyciela -> Słuchawki uczniów, 16 kHz G.711 u-law) --- */

export function encodePcm16ToUlaw(sample) {
  const BIAS = 0x84;
  const CLIP = 32635;
  let s = sample | 0;
  let sign = 0;
  if (s < 0) {
    s = -s;
    sign = 0x80;
  }
  if (s > CLIP) {
    s = CLIP;
  }
  s += BIAS;
  let exponent = 7;
  let mask = 0x4000;
  while (exponent > 0 && (s & mask) === 0) {
    exponent -= 1;
    mask >>= 1;
  }
  const mantissa = (s >> (exponent + 3)) & 0x0f;
  return (~(sign | (exponent << 4) | mantissa)) & 0xff;
}

export function getVoiceToggleState() {
  const stations = state.snapshot.stations || [];
  const receivingCount = stations.filter((s) => s.online && Boolean(s.voice_receiving)).length;
  return {
    active: state.voiceStreaming || Boolean(state.snapshot.voice_active) || receivingCount > 0,
    receivingCount
  };
}

export function updateVoiceToggleUI() {
  const btn = els.btnToggleVoice;
  if (!btn) return;
  const { active, receivingCount } = getVoiceToggleState();
  btn.setAttribute('aria-pressed', active ? 'true' : 'false');
  btn.title = active
    ? `Mikrofon AKTYWNY (${receivingCount} stacji słucha) — kliknij, aby zakończyć`
    : 'Mów do uczniów przez mikrofon na słuchawki';
  btn.setAttribute('aria-label', active ? 'Wyłącz transmisję głosu do uczniów' : 'Mów do uczniów przez mikrofon');
}

export function sendVoiceAudioPacket(ulawBytes) {
  if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
    return;
  }
  if (state.ws.bufferedAmount > 65536) {
    return;
  }
  const pkt = new Uint8Array(8 + ulawBytes.length);
  pkt[0] = 0x03;
  pkt[1] = 0x01;
  const seq = state.voiceSeq & 0xffff;
  state.voiceSeq = (state.voiceSeq + 1) & 0xffff;
  pkt[2] = seq & 0xff;
  pkt[3] = (seq >> 8) & 0xff;
  pkt[4] = 16000 & 0xff;
  pkt[5] = (16000 >> 8) & 0xff;
  pkt[6] = ulawBytes.length & 0xff;
  pkt[7] = (ulawBytes.length >> 8) & 0xff;
  pkt.set(ulawBytes, 8);
  state.ws.send(pkt.buffer);
}

export function releaseLocalVoicePipeline() {
  if (state.voiceProcessor) {
    state.voiceProcessor.onaudioprocess = null;
    try {
      state.voiceProcessor.disconnect();
    } catch {
      // ignoruj
    }
    state.voiceProcessor = null;
  }
  if (state.voiceSource) {
    try {
      state.voiceSource.disconnect();
    } catch {
      // ignoruj
    }
    state.voiceSource = null;
  }
  if (state.voiceZeroGain) {
    try {
      state.voiceZeroGain.disconnect();
    } catch {
      // ignoruj
    }
    state.voiceZeroGain = null;
  }
  if (state.voiceMediaStream) {
    for (const track of state.voiceMediaStream.getTracks()) {
      try {
        track.stop();
      } catch {
        // ignoruj
      }
    }
    state.voiceMediaStream = null;
  }
  if (state.voiceAudioCtx) {
    try {
      void state.voiceAudioCtx.close();
    } catch {
      // ignoruj
    }
    state.voiceAudioCtx = null;
  }
  state.voiceStreaming = false;
  state.voicePhase = 0;
  state.voicePrevSample = 0;
  state.voiceUlawFill = 0;
}

export async function stopVoiceBroadcast(notifyServer = true) {
  const wasActive = state.voiceStreaming || Boolean(state.snapshot.voice_active);
  releaseLocalVoicePipeline();
  state.snapshot.voice_active = false;
  if (Array.isArray(state.snapshot.stations)) {
    for (const st of state.snapshot.stations) {
      st.voice_receiving = false;
    }
  }
  updateVoiceToggleUI();

  if (notifyServer && state.authenticated) {
    try {
      await apiPost('/api/voice', { all: true, active: false });
      if (wasActive) {
        showToast('Zakończono transmisję głosu do uczniów.');
      }
    } catch (err) {
      showToast(err.message, 'error');
    }
  }
}

export async function startVoiceBroadcast() {
  if (!navigator.mediaDevices || typeof navigator.mediaDevices.getUserMedia !== 'function') {
    showToast('Przeglądarka nie udostępnia mikrofonu (sprawdź uprawnienia lub użyj http://127.0.0.1).', 'error');
    return;
  }
  if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
    showToast('Brak połączenia WebSocket z serwerem.', 'error');
    return;
  }

  let stream = null;
  let audioCtx = null;
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        channelCount: 1,
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true
      }
    });

    const stationIds = getTargetStationIds();
    const res = await apiPost('/api/voice', {
      station_ids: stationIds,
      active: true
    });
    const sentCount = Number(res.sent_count || res.count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    if (!res.active || sentCount === 0) {
      for (const track of stream.getTracks()) track.stop();
      if (outdated.length > 0) {
        showToast(`Stanowiska wymagają aktualizacji OTA (v3.0.0): ${outdated.join(', ')}`, 'error');
      } else {
        showToast('Brak wybranych stanowisk online gotowych do odbioru głosu.', 'error');
      }
      return;
    }

    const AudioCtx = window.AudioContext || window.webkitAudioContext;
    if (!AudioCtx) {
      for (const track of stream.getTracks()) track.stop();
      await stopVoiceBroadcast(true);
      showToast('Brak obsługi Web Audio API w tej przeglądarce.', 'error');
      return;
    }

    audioCtx = new AudioCtx();
    if (audioCtx.state === 'suspended') {
      await audioCtx.resume();
    }

    const source = audioCtx.createMediaStreamSource(stream);
    const processor = audioCtx.createScriptProcessor(1024, 1, 1);
    const zeroGain = audioCtx.createGain();
    zeroGain.gain.value = 0;

    state.voiceMediaStream = stream;
    state.voiceAudioCtx = audioCtx;
    state.voiceSource = source;
    state.voiceProcessor = processor;
    state.voiceZeroGain = zeroGain;
    state.voicePhase = 0;
    state.voicePrevSample = 0;
    state.voiceUlawFill = 0;
    state.voiceStreaming = true;
    state.snapshot.voice_active = true;

    const inputRate = audioCtx.sampleRate || 48000;
    const step = inputRate / 16000;
    processor.onaudioprocess = (ev) => {
      if (!state.voiceStreaming) return;
      const inp = ev.inputBuffer.getChannelData(0);
      if (!inp || inp.length === 0) return;

      while (state.voicePhase < inp.length) {
        const idx = Math.floor(state.voicePhase);
        const frac = state.voicePhase - idx;
        const s0 = idx === 0 ? state.voicePrevSample : inp[idx - 1];
        const s1 = inp[idx];
        const sampleFloat = s0 + (s1 - s0) * frac;
        const pcm16 = Math.max(-32768, Math.min(32767, Math.round(sampleFloat * 32767)));
        state.voiceUlawBuf[state.voiceUlawFill++] = encodePcm16ToUlaw(pcm16);
        if (state.voiceUlawFill >= 320) {
          sendVoiceAudioPacket(state.voiceUlawBuf);
          state.voiceUlawFill = 0;
        }
        state.voicePhase += step;
      }
      state.voicePrevSample = inp[inp.length - 1];
      state.voicePhase -= inp.length;
    };

    source.connect(processor);
    processor.connect(zeroGain);
    zeroGain.connect(audioCtx.destination);

    updateVoiceToggleUI();
    showToast(`Mikrofon WŁĄCZONY — słucha ${pluralizeStations(sentCount)}.`, 'success');
    if (outdated.length > 0) {
      showToast(`Wymaga aktualizacji OTA (v3.0.0): ${outdated.join(', ')}`, 'info');
    }
  } catch (err) {
    if (stream) {
      for (const track of stream.getTracks()) track.stop();
    }
    if (audioCtx) {
      try {
        void audioCtx.close();
      } catch {
        // ignoruj
      }
    }
    await stopVoiceBroadcast(true);
    showToast(`Nie udało się uruchomić mikrofonu: ${err.message}`, 'error');
  }
}

export async function toggleVoiceBroadcast() {
  const { active } = getVoiceToggleState();
  if (active) {
    await stopVoiceBroadcast(true);
  } else {
    await startVoiceBroadcast();
  }
}

export async function disableVoiceForStation(stationId) {
  const remaining = (state.snapshot.stations || [])
    .filter((s) => s.online && s.voice_receiving && s.id !== stationId)
    .map((s) => s.id);
  if (remaining.length === 0) {
    await stopVoiceBroadcast(true);
    return;
  }
  try {
    await apiPost('/api/voice', { station_ids: remaining, active: true });
    showToast(`Wyłączono dźwięk na stanowisku ${stationId}.`);
  } catch (err) {
    showToast(err.message, 'error');
  }
}

/* --- Instrukcja krok po kroku (prawy panel na ekranie uczniów) --- */

export function syncDraftFromSnapshotSteps() {
  const cfg = state.snapshot.lesson_steps || {};
  const steps = Array.isArray(cfg.steps) && cfg.steps.length > 0 ? cfg.steps.slice() : [''];
  state.lessonDraft = {
    title: typeof cfg.title === 'string' && cfg.title.trim() ? cfg.title : 'Instrukcja krok po kroku',
    steps,
    current_step: typeof cfg.current_step === 'number' ? cfg.current_step : null
  };
}

export function updateStepsButtonUI() {
  const btn = els.btnOpenSteps;
  if (!btn) return;
  const cfg = state.snapshot.lesson_steps || {};
  const isActive = Boolean(cfg.active && Array.isArray(cfg.steps) && cfg.steps.length > 0);
  btn.setAttribute('aria-pressed', isActive ? 'true' : 'false');
  btn.title = isActive
    ? `Instrukcja widoczna u uczniów (${cfg.steps.length} kroków) — kliknij, aby edytować`
    : 'Instrukcja krok po kroku (prawy panel na ekranie uczniów)';
}

export function renderStepsEditor() {
  if (!els.stepsEditorList) return;
  els.stepsEditorList.innerHTML = '';
  const steps = state.lessonDraft.steps;

  steps.forEach((txt, idx) => {
    const row = document.createElement('div');
    row.className = 'step-editor-row';
    if (state.lessonDraft.current_step === idx) {
      row.classList.add('is-current');
    }

    const curBtn = document.createElement('button');
    curBtn.type = 'button';
    curBtn.className = 'step-current-btn';
    curBtn.textContent = String(idx + 1);
    curBtn.title = state.lessonDraft.current_step === idx
      ? 'Aktualnie podświetlony krok — kliknij, aby odznaczyć'
      : 'Oznacz jako bieżący krok (podświetli u uczniów)';
    curBtn.addEventListener('click', () => {
      state.lessonDraft.current_step = state.lessonDraft.current_step === idx ? null : idx;
      renderStepsEditor();
      if (state.snapshot.lesson_steps && state.snapshot.lesson_steps.active) {
        void publishLessonSteps(true, false);
      }
    });

    const input = document.createElement('input');
    input.type = 'text';
    input.maxLength = 220;
    input.className = 'step-text-input';
    input.placeholder = `Krok ${idx + 1}...`;
    input.value = txt;
    input.addEventListener('input', () => {
      state.lessonDraft.steps[idx] = input.value;
    });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        state.lessonDraft.steps.splice(idx + 1, 0, '');
        renderStepsEditor();
        const inputs = els.stepsEditorList.querySelectorAll('.step-text-input');
        if (inputs[idx + 1]) inputs[idx + 1].focus();
      }
    });

    const upBtn = document.createElement('button');
    upBtn.type = 'button';
    upBtn.className = 'btn btn-xs btn-secondary step-row-btn';
    upBtn.textContent = '↑';
    upBtn.title = 'Przesuń krok wyżej';
    upBtn.disabled = idx === 0;
    upBtn.addEventListener('click', () => {
      if (idx === 0) return;
      const item = state.lessonDraft.steps.splice(idx, 1)[0];
      state.lessonDraft.steps.splice(idx - 1, 0, item);
      if (state.lessonDraft.current_step === idx) state.lessonDraft.current_step = idx - 1;
      else if (state.lessonDraft.current_step === idx - 1) state.lessonDraft.current_step = idx;
      renderStepsEditor();
    });

    const downBtn = document.createElement('button');
    downBtn.type = 'button';
    downBtn.className = 'btn btn-xs btn-secondary step-row-btn';
    downBtn.textContent = '↓';
    downBtn.title = 'Przesuń krok niżej';
    downBtn.disabled = idx >= steps.length - 1;
    downBtn.addEventListener('click', () => {
      if (idx >= state.lessonDraft.steps.length - 1) return;
      const item = state.lessonDraft.steps.splice(idx, 1)[0];
      state.lessonDraft.steps.splice(idx + 1, 0, item);
      if (state.lessonDraft.current_step === idx) state.lessonDraft.current_step = idx + 1;
      else if (state.lessonDraft.current_step === idx + 1) state.lessonDraft.current_step = idx;
      renderStepsEditor();
    });

    const delBtn = document.createElement('button');
    delBtn.type = 'button';
    delBtn.className = 'btn btn-xs btn-ghost step-row-btn';
    delBtn.textContent = '×';
    delBtn.title = 'Usuń krok';
    delBtn.addEventListener('click', () => {
      state.lessonDraft.steps.splice(idx, 1);
      if (state.lessonDraft.steps.length === 0) {
        state.lessonDraft.steps.push('');
        state.lessonDraft.current_step = null;
      } else if (state.lessonDraft.current_step === idx) {
        state.lessonDraft.current_step = null;
      } else if (typeof state.lessonDraft.current_step === 'number' && state.lessonDraft.current_step > idx) {
        state.lessonDraft.current_step -= 1;
      }
      renderStepsEditor();
    });

    row.append(curBtn, input, upBtn, downBtn, delBtn);
    els.stepsEditorList.appendChild(row);
  });
}

export function openStepsDialog() {
  syncDraftFromSnapshotSteps();
  if (els.stepsTitleInput) {
    els.stepsTitleInput.value = state.lessonDraft.title;
  }
  renderStepsEditor();
  if (els.dialogSteps) {
    els.dialogSteps.showModal();
  }
}

export async function publishLessonSteps(active, closeDialogAfter = true) {
  const rawTitle = (els.stepsTitleInput ? els.stepsTitleInput.value : state.lessonDraft.title) || 'Instrukcja krok po kroku';
  const cleanedSteps = [];
  let remappedCurrent = null;
  state.lessonDraft.steps.forEach((raw, rawIdx) => {
    const t = String(raw || '').trim();
    if (!t) return;
    if (state.lessonDraft.current_step === rawIdx) {
      remappedCurrent = cleanedSteps.length;
    }
    cleanedSteps.push(t);
  });

  if (active && cleanedSteps.length === 0) {
    showToast('Wpisz co najmniej jeden krok instrukcji.', 'error');
    return;
  }

  try {
    const res = await apiPost('/api/lesson-steps', {
      active: Boolean(active),
      title: rawTitle.trim() || 'Instrukcja krok po kroku',
      steps: cleanedSteps,
      current_step: remappedCurrent,
      station_ids: getTargetStationIds()
    });
    if (res.lesson_steps) {
      state.snapshot.lesson_steps = res.lesson_steps;
      syncDraftFromSnapshotSteps();
      updateStepsButtonUI();
    }
    if (closeDialogAfter && els.dialogSteps && els.dialogSteps.open) {
      els.dialogSteps.close();
    }
    if (closeDialogAfter) {
      showToast(
        active
          ? `Wysłano instrukcję krok po kroku (${cleanedSteps.length} kroków).`
          : 'Ukryto panel kroków na ekranach uczniów.',
        'success'
      );
    }
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export async function triggerWakeOnLan(explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  if (els.btnWolWake) {
    els.btnWolWake.disabled = true;
  }
  try {
    const res = await apiPost('/api/wol', { station_ids: stationIds });
    const sent = Number(res.sent_count || 0);
    const missing = Array.isArray(res.missing_mac_stations) ? res.missing_mac_stations : [];
    if (sent > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        `> Wysłano Wake-on-LAN (Magic Packet) do ${pluralizeStations(sent)}`,
        'is-ok'
      );
      showToast(`Wysłano sygnał wybudzania WoL (${sent} stacji).`, 'success');
    } else {
      showToast('Brak zapisanych adresów MAC dla wybranych stanowisk (komputer musi połączyć się choć raz).', 'error');
    }
    if (missing.length > 0 && sent > 0) {
      showToast(`Pominięto bez MAC: ${missing.join(', ')}`, 'info');
    }
  } catch (err) {
    showToast(err.message, 'error');
  } finally {
    if (els.btnWolWake) {
      els.btnWolWake.disabled = false;
    }
  }
}

