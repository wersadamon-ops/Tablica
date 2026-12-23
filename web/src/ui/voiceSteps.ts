import {
  apiDelete,
  apiPost,
  getErrorMessage,
  getTargetStationIds,
  pluralizeStations,
  showToast,
} from '../net/http';
import { sendWsBinary } from '../net/wsTransport';
import { els, state } from '../state/store';
import {
  type LaunchResponse,
  type LessonStepsResponse,
  type LessonTemplatesResponse,
  packVoicePacket,
  type VoiceResponse,
  type WolResponse,
} from '../types/protocol';
import { sendTimerAction } from './classroomTools';

interface WebkitAudioWindow extends Window {
  webkitAudioContext?: typeof AudioContext;
}

const WORKLET_SOURCE = `
class TablicaMicProcessor extends AudioWorkletProcessor {
  process(inputs) {
    const input = inputs[0];
    if (input && input[0] && input[0].length > 0) {
      const ch = input[0];
      const copy = new Float32Array(ch.length);
      copy.set(ch);
      this.port.postMessage(copy, [copy.buffer]);
    }
    return true;
  }
}
registerProcessor('tablica-mic-processor', TablicaMicProcessor);
`;

/* --- Transmisja głosu (Mikrofon nauczyciela -> Słuchawki uczniów, 16 kHz G.711 u-law) --- */

export function encodePcm16ToUlaw(sample: number): number {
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
  return ~(sign | (exponent << 4) | mantissa) & 0xff;
}

export function getVoiceToggleState(): { active: boolean; receivingCount: number } {
  const stations = state.snapshot.stations;
  const receivingCount = stations.filter((s) => s.online && Boolean(s.voice_receiving)).length;
  return {
    active: state.voiceStreaming || Boolean(state.snapshot.voice_active) || receivingCount > 0,
    receivingCount,
  };
}

export function updateVoiceToggleUI(): void {
  const btn = els.btnToggleVoice;
  if (!btn) return;
  const { active, receivingCount } = getVoiceToggleState();
  btn.setAttribute('aria-pressed', active ? 'true' : 'false');
  btn.title = active
    ? `Mikrofon AKTYWNY (${receivingCount} stacji słucha) — kliknij, aby zakończyć`
    : 'Mów do uczniów przez mikrofon na słuchawki';
  btn.setAttribute(
    'aria-label',
    active ? 'Wyłącz transmisję głosu do uczniów' : 'Mów do uczniów przez mikrofon',
  );
}

export function sendVoiceAudioPacket(ulawBytes: Uint8Array): void {
  if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
    return;
  }
  const seq = state.voiceSeq & 0xffff;
  state.voiceSeq = (state.voiceSeq + 1) & 0xffff;
  const pkt = packVoicePacket(seq, 16000, ulawBytes);
  sendWsBinary(pkt);
}

function processMicSamples(inp: Float32Array, step: number): void {
  if (!state.voiceStreaming || inp.length === 0) return;

  while (state.voicePhase < inp.length) {
    const idx = Math.floor(state.voicePhase);
    const frac = state.voicePhase - idx;
    const s0 = idx === 0 ? state.voicePrevSample : (inp[idx - 1] ?? 0);
    const s1 = inp[idx] ?? 0;
    const sampleFloat = s0 + (s1 - s0) * frac;
    const pcm16 = Math.max(-32768, Math.min(32767, Math.round(sampleFloat * 32767)));
    state.voiceUlawBuf[state.voiceUlawFill] = encodePcm16ToUlaw(pcm16);
    state.voiceUlawFill += 1;
    if (state.voiceUlawFill >= 320) {
      sendVoiceAudioPacket(state.voiceUlawBuf);
      state.voiceUlawFill = 0;
    }
    state.voicePhase += step;
  }
  state.voicePrevSample = inp[inp.length - 1] ?? 0;
  state.voicePhase -= inp.length;
}

export function releaseLocalVoicePipeline(): void {
  if (state.voiceWorkletNode) {
    state.voiceWorkletNode.port.onmessage = null;
    try {
      state.voiceWorkletNode.disconnect();
    } catch {
      // ignoruj
    }
    state.voiceWorkletNode = null;
  }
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

export async function stopVoiceBroadcast(notifyServer = true): Promise<void> {
  const wasActive = state.voiceStreaming || Boolean(state.snapshot.voice_active);
  releaseLocalVoicePipeline();
  state.snapshot.voice_active = false;
  for (const st of state.snapshot.stations) {
    st.voice_receiving = false;
  }
  updateVoiceToggleUI();

  if (notifyServer && state.authenticated) {
    try {
      await apiPost<VoiceResponse>('/api/voice', { all: true, active: false });
      if (wasActive) {
        showToast('Zakończono transmisję głosu do uczniów.');
      }
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  }
}

export async function startVoiceBroadcast(): Promise<void> {
  if (!navigator.mediaDevices || typeof navigator.mediaDevices.getUserMedia !== 'function') {
    showToast(
      'Przeglądarka nie udostępnia mikrofonu (sprawdź uprawnienia lub użyj http://127.0.0.1).',
      'error',
    );
    return;
  }
  if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
    showToast('Brak połączenia WebSocket z serwerem.', 'error');
    return;
  }

  let stream: MediaStream | null = null;
  let audioCtx: AudioContext | null = null;
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        channelCount: 1,
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
      },
    });

    const stationIds = getTargetStationIds();
    const res = await apiPost<VoiceResponse>('/api/voice', {
      station_ids: stationIds,
      active: true,
    });
    const sentCount = Number(res.sent_count || res.count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    if (!res.active || sentCount === 0) {
      for (const track of stream.getTracks()) track.stop();
      if (outdated.length > 0) {
        showToast(`Stanowiska wymagają aktualizacji OTA: ${outdated.join(', ')}`, 'error');
      } else {
        showToast('Brak wybranych stanowisk online gotowych do odbioru głosu.', 'error');
      }
      return;
    }

    const win = window as WebkitAudioWindow;
    const AudioCtx = window.AudioContext ?? win.webkitAudioContext;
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
    const zeroGain = audioCtx.createGain();
    zeroGain.gain.value = 0;

    state.voiceMediaStream = stream;
    state.voiceAudioCtx = audioCtx;
    state.voiceSource = source;
    state.voiceZeroGain = zeroGain;
    state.voicePhase = 0;
    state.voicePrevSample = 0;
    state.voiceUlawFill = 0;
    state.voiceStreaming = true;
    state.snapshot.voice_active = true;

    const inputRate = audioCtx.sampleRate || 48000;
    const step = inputRate / 16000;

    let attachedWorklet = false;
    if (audioCtx.audioWorklet && typeof AudioWorkletNode === 'function') {
      const workletBlob = new Blob([WORKLET_SOURCE], { type: 'application/javascript' });
      const workletUrl = URL.createObjectURL(workletBlob);
      try {
        await audioCtx.audioWorklet.addModule(workletUrl);
        const workletNode = new AudioWorkletNode(audioCtx, 'tablica-mic-processor', {
          numberOfInputs: 1,
          numberOfOutputs: 1,
          channelCount: 1,
        });
        workletNode.port.onmessage = (ev: MessageEvent<Float32Array>) => {
          if (ev.data instanceof Float32Array) {
            processMicSamples(ev.data, step);
          }
        };
        state.voiceWorkletNode = workletNode;
        source.connect(workletNode);
        workletNode.connect(zeroGain);
        zeroGain.connect(audioCtx.destination);
        attachedWorklet = true;
      } catch {
        attachedWorklet = false;
      } finally {
        URL.revokeObjectURL(workletUrl);
      }
    }

    if (!attachedWorklet) {
      const processor = audioCtx.createScriptProcessor(1024, 1, 1);
      state.voiceProcessor = processor;
      processor.onaudioprocess = (ev: AudioProcessingEvent) => {
        const inp = ev.inputBuffer.getChannelData(0);
        processMicSamples(inp, step);
      };
      source.connect(processor);
      processor.connect(zeroGain);
      zeroGain.connect(audioCtx.destination);
    }

    updateVoiceToggleUI();
    showToast(`Mikrofon WŁĄCZONY — słucha ${pluralizeStations(sentCount)}.`, 'success');
    if (outdated.length > 0) {
      showToast(`Wymaga aktualizacji OTA: ${outdated.join(', ')}`, 'info');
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
    showToast(`Nie udało się uruchomić mikrofonu: ${getErrorMessage(err)}`, 'error');
  }
}

export async function toggleVoiceBroadcast(): Promise<void> {
  const { active } = getVoiceToggleState();
  if (active) {
    await stopVoiceBroadcast(true);
  } else {
    await startVoiceBroadcast();
  }
}

export async function disableVoiceForStation(stationId: string): Promise<void> {
  const remaining = state.snapshot.stations
    .filter((s) => s.online && s.voice_receiving && s.id !== stationId)
    .map((s) => s.id);
  if (remaining.length === 0) {
    await stopVoiceBroadcast(true);
    return;
  }
  try {
    await apiPost<VoiceResponse>('/api/voice', { station_ids: remaining, active: true });
    showToast(`Wyłączono dźwięk na stanowisku ${stationId}.`);
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

/* --- Instrukcja krok po kroku (prawy panel na ekranie uczniów) --- */

export function syncDraftFromSnapshotSteps(): void {
  const cfg = state.snapshot.lesson_steps;
  const steps = Array.isArray(cfg.steps) && cfg.steps.length > 0 ? cfg.steps.slice() : [''];
  state.lessonDraft = {
    title:
      typeof cfg.title === 'string' && cfg.title.trim() ? cfg.title : 'Instrukcja krok po kroku',
    steps,
    current_step: typeof cfg.current_step === 'number' ? cfg.current_step : null,
  };
}

export function updateStepsButtonUI(): void {
  const btn = els.btnOpenSteps;
  if (!btn) return;
  const cfg = state.snapshot.lesson_steps;
  const isActive = Boolean(cfg.active && Array.isArray(cfg.steps) && cfg.steps.length > 0);
  btn.setAttribute('aria-pressed', isActive ? 'true' : 'false');
  btn.title = isActive
    ? `Instrukcja widoczna u uczniów (${cfg.steps.length} kroków) — kliknij, aby edytować`
    : 'Instrukcja krok po kroku (prawy panel na ekranie uczniów)';
}

function getOnlineStationsWithSteps(): typeof state.snapshot.stations {
  return state.snapshot.stations.filter((st) => st.online);
}

function computeStepMaskProgress(idx: number): {
  done: number;
  total: number;
  tooltip: string;
} {
  const online = getOnlineStationsWithSteps();
  if (online.length === 0 || idx < 0 || idx >= 32) {
    return { done: 0, total: 0, tooltip: '' };
  }
  const doneNames: string[] = [];
  const pendingNames: string[] = [];
  for (const st of online) {
    const label = st.student_name?.trim() || st.name || st.id;
    const isDone = (((st.steps_mask ?? 0) >>> idx) & 1) === 1;
    if (isDone) {
      doneNames.push(label);
    } else {
      pendingNames.push(label);
    }
  }
  const parts: string[] = [];
  if (doneNames.length > 0) parts.push(`Ukończyli: ${doneNames.join(', ')}`);
  if (pendingNames.length > 0) parts.push(`Pozostali: ${pendingNames.join(', ')}`);
  return {
    done: doneNames.length,
    total: online.length,
    tooltip: parts.join(' | '),
  };
}

export function updateStepsProgressSummary(): void {
  const summaryEl = els.stepsProgressSummary;
  if (!summaryEl) return;
  const cfg = state.snapshot.lesson_steps;
  const online = getOnlineStationsWithSteps();
  if (!cfg.active || cfg.steps.length === 0 || online.length === 0) {
    summaryEl.hidden = true;
    summaryEl.textContent = '';
    return;
  }
  const activeCount = online.filter((st) => (st.steps_total || 0) > 0).length;
  const finishedAllCount = online.filter(
    (st) => (st.steps_total || 0) > 0 && (st.steps_done || 0) >= (st.steps_total || 0),
  ).length;
  summaryEl.hidden = false;
  summaryEl.textContent = `Postęp klasy: ${finishedAllCount}/${online.length} ukończyło wszystkie kroki (aktywnych: ${activeCount})`;
}

export function refreshStepsProgressBadgesOnly(): void {
  updateStepsProgressSummary();
  const container = els.stepsEditorList;
  if (!container) return;
  const cfg = state.snapshot.lesson_steps;
  const badges = container.querySelectorAll<HTMLSpanElement>('[data-step-progress-idx]');
  badges.forEach((badge) => {
    const idx = Number.parseInt(badge.dataset.stepProgressIdx || '', 10);
    if (!Number.isFinite(idx) || !cfg.active || idx >= cfg.steps.length || idx >= 32) {
      badge.hidden = true;
      return;
    }
    const info = computeStepMaskProgress(idx);
    if (info.total <= 0) {
      badge.hidden = true;
      return;
    }
    badge.hidden = false;
    badge.textContent = `${info.done}/${info.total}`;
    badge.classList.toggle('is-all-done', info.done >= info.total);
    badge.title = info.tooltip;
  });
}

export function renderLessonTemplatesSelect(): void {
  const select = els.stepsTemplateSelect;
  if (!select) return;
  const templates = state.snapshot.lesson_templates ?? [];
  const prevValue = select.value;

  select.replaceChildren();
  const placeholder = document.createElement('option');
  placeholder.value = '';
  placeholder.textContent =
    templates.length > 0 ? '-- Wybierz szablon --' : '-- Brak zapisanych szablonów --';
  select.appendChild(placeholder);

  for (const tpl of templates) {
    const opt = document.createElement('option');
    opt.value = tpl.id;
    const suffix = tpl.timer_mins
      ? ` (${tpl.steps.length} kroków, ${tpl.timer_mins} min)`
      : ` (${tpl.steps.length} kroków)`;
    opt.textContent = `${tpl.name}${suffix}`;
    select.appendChild(opt);
  }

  if (prevValue && templates.some((t) => t.id === prevValue)) {
    select.value = prevValue;
  } else {
    select.value = '';
  }

  const hasSelection = Boolean(select.value);
  if (els.btnLoadTemplate) els.btnLoadTemplate.disabled = !hasSelection;
  if (els.btnDeleteTemplate) els.btnDeleteTemplate.disabled = !hasSelection;
}

export function loadSelectedTemplate(): void {
  const id = els.stepsTemplateSelect?.value || '';
  if (!id) {
    showToast('Wybierz szablon z listy.', 'info');
    return;
  }
  const tpl = (state.snapshot.lesson_templates ?? []).find((t) => t.id === id);
  if (!tpl) {
    showToast('Nie znaleziono wybranego szablonu.', 'error');
    return;
  }
  state.lessonDraft = {
    title: tpl.title || tpl.name || 'Instrukcja krok po kroku',
    steps: tpl.steps.length > 0 ? tpl.steps.slice() : [''],
    current_step: null,
  };
  if (els.stepsTitleInput) {
    els.stepsTitleInput.value = state.lessonDraft.title;
  }
  if (els.stepsTemplateNameInput) {
    els.stepsTemplateNameInput.value = tpl.name;
  }
  if (els.stepsTemplateUrlsInput) {
    els.stepsTemplateUrlsInput.value = (tpl.quick_urls ?? []).join('\n');
  }
  if (els.stepsTemplateTimerInput) {
    els.stepsTemplateTimerInput.value = tpl.timer_mins ? String(tpl.timer_mins) : '';
  }
  renderStepsEditor();
  updateStepsProgressSummary();
  showToast(`Wczytano szablon „${tpl.name}”`, 'success');
}

function parseTemplateQuickUrls(): string[] {
  return (els.stepsTemplateUrlsInput?.value || '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => /^https?:\/\//i.test(line))
    .slice(0, 5);
}

function parseTemplateTimerMins(): number | null {
  const raw = els.stepsTemplateTimerInput?.value.trim() || '';
  if (!raw) return null;
  const val = Number.parseInt(raw, 10);
  if (!Number.isFinite(val) || val < 1 || val > 90) return null;
  return val;
}

export async function saveCurrentAsTemplate(): Promise<void> {
  const cleanedSteps = state.lessonDraft.steps
    .map((s) => String(s ?? '').trim())
    .filter((s) => s.length > 0);
  if (cleanedSteps.length === 0) {
    showToast('Dodaj co najmniej jeden krok przed zapisaniem szablonu.', 'error');
    return;
  }
  const title = els.stepsTitleInput?.value.trim() || 'Instrukcja krok po kroku';
  const name = els.stepsTemplateNameInput?.value.trim() || title;
  const selectedId = els.stepsTemplateSelect?.value || '';
  const selectedTpl = (state.snapshot.lesson_templates ?? []).find((t) => t.id === selectedId);
  const idToUpdate = selectedTpl && selectedTpl.name === name ? selectedTpl.id : undefined;

  try {
    const res = await apiPost<LessonTemplatesResponse>('/api/lesson-templates', {
      ...(idToUpdate ? { id: idToUpdate } : {}),
      name,
      title,
      steps: cleanedSteps,
      quick_urls: parseTemplateQuickUrls(),
      timer_mins: parseTemplateTimerMins(),
    });
    state.snapshot.lesson_templates = res.templates ?? [];
    renderLessonTemplatesSelect();
    if (res.template && els.stepsTemplateSelect) {
      els.stepsTemplateSelect.value = res.template.id;
      if (els.btnLoadTemplate) els.btnLoadTemplate.disabled = false;
      if (els.btnDeleteTemplate) els.btnDeleteTemplate.disabled = false;
    }
    showToast(`Zapisano szablon „${name}”`, 'success');
  } catch (err) {
    showToast(`Nie udało się zapisać szablonu: ${getErrorMessage(err)}`, 'error');
  }
}

export async function deleteSelectedTemplate(): Promise<void> {
  const id = els.stepsTemplateSelect?.value || '';
  if (!id) {
    showToast('Wybierz szablon do usunięcia.', 'info');
    return;
  }
  try {
    const res = await apiDelete<LessonTemplatesResponse>(
      `/api/lesson-templates/${encodeURIComponent(id)}`,
    );
    state.snapshot.lesson_templates = res.templates ?? [];
    renderLessonTemplatesSelect();
    showToast('Usunięto szablon lekcji', 'info');
  } catch (err) {
    showToast(`Nie udało się usunąć szablonu: ${getErrorMessage(err)}`, 'error');
  }
}

export function renderStepsEditor(): void {
  const container = els.stepsEditorList;
  if (!container) return;
  container.replaceChildren();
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
    curBtn.title =
      state.lessonDraft.current_step === idx
        ? 'Aktualnie podświetlony krok — kliknij, aby odznaczyć'
        : 'Oznacz jako bieżący krok (podświetli u uczniów)';
    curBtn.addEventListener('click', () => {
      state.lessonDraft.current_step = state.lessonDraft.current_step === idx ? null : idx;
      renderStepsEditor();
      if (state.snapshot.lesson_steps.active) {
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
    input.addEventListener('keydown', (e: KeyboardEvent) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        state.lessonDraft.steps.splice(idx + 1, 0, '');
        renderStepsEditor();
        const inputs = container.querySelectorAll<HTMLInputElement>('.step-text-input');
        inputs[idx + 1]?.focus();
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
      const removed = state.lessonDraft.steps.splice(idx, 1);
      const item = removed[0] ?? '';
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
      const removed = state.lessonDraft.steps.splice(idx, 1);
      const item = removed[0] ?? '';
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
      } else if (
        typeof state.lessonDraft.current_step === 'number' &&
        state.lessonDraft.current_step > idx
      ) {
        state.lessonDraft.current_step -= 1;
      }
      renderStepsEditor();
    });

    const badge = document.createElement('span');
    badge.className = 'step-progress-badge';
    badge.dataset.stepProgressIdx = String(idx);
    const liveCfg = state.snapshot.lesson_steps;
    const progressInfo = computeStepMaskProgress(idx);
    if (liveCfg.active && idx < liveCfg.steps.length && idx < 32 && progressInfo.total > 0) {
      badge.textContent = `${progressInfo.done}/${progressInfo.total}`;
      badge.classList.toggle('is-all-done', progressInfo.done >= progressInfo.total);
      badge.title = progressInfo.tooltip;
      badge.hidden = false;
    } else {
      badge.hidden = true;
    }

    row.append(curBtn, input, badge, upBtn, downBtn, delBtn);
    container.appendChild(row);
  });
  updateStepsProgressSummary();
}

export function openStepsDialog(): void {
  syncDraftFromSnapshotSteps();
  if (els.stepsTitleInput) {
    els.stepsTitleInput.value = state.lessonDraft.title;
  }
  renderLessonTemplatesSelect();
  renderStepsEditor();
  updateStepsProgressSummary();
  els.dialogSteps?.showModal();
}

export async function publishLessonSteps(active: boolean, closeDialogAfter = true): Promise<void> {
  const rawTitle =
    (els.stepsTitleInput ? els.stepsTitleInput.value : state.lessonDraft.title) ||
    'Instrukcja krok po kroku';
  const cleanedSteps: string[] = [];
  let remappedCurrent: number | null = null;

  state.lessonDraft.steps.forEach((raw, rawIdx) => {
    const t = String(raw ?? '').trim();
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
    const res = await apiPost<LessonStepsResponse>('/api/lesson-steps', {
      active: Boolean(active),
      title: rawTitle.trim() || 'Instrukcja krok po kroku',
      steps: cleanedSteps,
      current_step: remappedCurrent,
      station_ids: getTargetStationIds(),
    });
    if (res.lesson_steps) {
      state.snapshot.lesson_steps = res.lesson_steps;
      syncDraftFromSnapshotSteps();
      updateStepsButtonUI();
      updateStepsProgressSummary();
    }
    if (active && closeDialogAfter) {
      const quickUrls = parseTemplateQuickUrls();
      const targetIds = getTargetStationIds();
      for (const url of quickUrls) {
        await apiPost<LaunchResponse>('/api/launch', {
          station_ids: targetIds,
          kind: 'url',
          target: url,
        }).catch(() => null);
      }
      const timerMins = parseTemplateTimerMins();
      if (timerMins !== null) {
        await sendTimerAction('start', {
          duration_secs: timerMins * 60,
          label: rawTitle.trim() || 'Czas pracy',
          on_finish: 'none',
        });
      }
    }
    if (closeDialogAfter && els.dialogSteps?.open) {
      els.dialogSteps.close();
    }
    if (closeDialogAfter) {
      showToast(
        active
          ? `Wysłano instrukcję krok po kroku (${cleanedSteps.length} kroków).`
          : 'Ukryto panel kroków na ekranach uczniów.',
        'success',
      );
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function triggerWakeOnLan(explicitStationIds: string[] | null = null): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  if (els.btnWolWake) {
    els.btnWolWake.disabled = true;
  }
  try {
    const res = await apiPost<WolResponse>('/api/wol', { station_ids: stationIds });
    const sent = Number(res.sent_count || 0);
    const missing = Array.isArray(res.missing_mac_stations) ? res.missing_mac_stations : [];
    if (sent > 0) {
      showToast(`Wysłano sygnał wybudzania WoL (${sent} stacji).`, 'success');
    } else {
      showToast(
        'Brak zapisanych adresów MAC dla wybranych stanowisk (komputer musi połączyć się choć raz).',
        'error',
      );
    }
    if (missing.length > 0 && sent > 0) {
      showToast(`Pominięto bez MAC: ${missing.join(', ')}`, 'info');
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  } finally {
    if (els.btnWolWake) {
      els.btnWolWake.disabled = false;
    }
  }
}
