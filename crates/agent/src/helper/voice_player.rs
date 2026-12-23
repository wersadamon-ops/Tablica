use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tablica_protocol::voice_codec::{decode_ulaw_slice_to_pcm16, VOICE_SAMPLE_RATE};
use tracing::{info, warn};
use windows::core::GUID;
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_MAPPER: u32 = u32::MAX;
const CALLBACK_NULL: u32 = 0;
const MMSYSERR_NOERROR: u32 = 0;
const WHDR_INQUEUE: u32 = 0x0000_0010;
const WHDR_PREPARED: u32 = 0x0000_0002;
const NUM_WAVE_SLOTS: usize = 12;
const MAX_PCM_SLOT_BYTES: usize = 8192;
const IDLE_CLOSE_MS: u128 = 2500;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct WaveFormatEx {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

#[repr(C)]
struct WaveHdr {
    lp_data: *mut u8,
    dw_buffer_length: u32,
    dw_bytes_recorded: u32,
    dw_user: usize,
    dw_flags: u32,
    dw_loops: u32,
    lp_next: *mut WaveHdr,
    reserved: usize,
}

#[link(name = "winmm")]
extern "system" {
    fn waveOutOpen(
        phwo: *mut *mut c_void,
        u_device_id: u32,
        pwfx: *const WaveFormatEx,
        dw_callback: usize,
        dw_instance: usize,
        fdw_open: u32,
    ) -> u32;
    fn waveOutPrepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutUnprepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutWrite(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutReset(hwo: *mut c_void) -> u32;
    fn waveOutClose(hwo: *mut c_void) -> u32;
    fn waveOutSetVolume(hwo: *mut c_void, dw_volume: u32) -> u32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        rclsid: *const GUID,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
}

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);

#[inline]
unsafe fn com_vtbl_slot<T: Copy>(obj: *mut c_void, slot_index: usize) -> T {
    let vtbl = *(obj.cast::<*const *const c_void>());
    std::ptr::read(vtbl.add(slot_index).cast::<T>())
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 = com_vtbl_slot(obj, 2);
        let _ = release_fn(obj);
    }
}

/// Odcisza domyślne wyjście audio (słuchawki/głośniki) w sesji ucznia i dba o minimalną słyszalność głosu nauczyciela.
pub fn ensure_audio_output_audible_best_effort() {
    // SAFETY: Standardowe wywołania COMCoreAudio (`IMMDeviceEnumerator` -> `IMMDevice` -> `IAudioEndpointVolume`)
    // z gwarantowanym zwolnieniem wszystkich interfejsów oraz `CoUninitialize`.
    unsafe {
        let hr_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr_init.is_ok();

        let mut enumerator: *mut c_void = null_mut();
        let hr_enum = CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL.0,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr_enum >= 0 && !enumerator.is_null() {
            {
                type GetDefaultFn =
                    unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
                let get_default: GetDefaultFn = com_vtbl_slot(enumerator, 4);
                let mut device: *mut c_void = null_mut();
                // eRender = 0, eConsole = 0
                if get_default(enumerator, 0, 0, &mut device) >= 0 && !device.is_null() {
                    type ActivateFn = unsafe extern "system" fn(
                        *mut c_void,
                        *const GUID,
                        u32,
                        *mut c_void,
                        *mut *mut c_void,
                    ) -> i32;
                    let activate: ActivateFn = com_vtbl_slot(device, 3);
                    let mut endpoint_vol: *mut c_void = null_mut();
                    if activate(
                        device,
                        &IID_IAUDIO_ENDPOINT_VOLUME,
                        CLSCTX_ALL.0,
                        null_mut(),
                        &mut endpoint_vol,
                    ) >= 0
                        && !endpoint_vol.is_null()
                    {
                        type SetMuteFn =
                            unsafe extern "system" fn(*mut c_void, i32, *const GUID) -> i32;
                        type GetScalarFn = unsafe extern "system" fn(*mut c_void, *mut f32) -> i32;
                        type SetScalarFn =
                            unsafe extern "system" fn(*mut c_void, f32, *const GUID) -> i32;
                        let set_mute: SetMuteFn = com_vtbl_slot(endpoint_vol, 14);
                        let _ = set_mute(endpoint_vol, 0, std::ptr::null());

                        let get_scalar: GetScalarFn = com_vtbl_slot(endpoint_vol, 9);
                        let set_scalar: SetScalarFn = com_vtbl_slot(endpoint_vol, 7);
                        let mut level = 0.0_f32;
                        if get_scalar(endpoint_vol, &mut level) >= 0 && level < 0.35 {
                            let _ = set_scalar(endpoint_vol, 0.60, std::ptr::null());
                        }
                        com_release(endpoint_vol);
                    }
                    com_release(device);
                }
                com_release(enumerator);
            }
        }

        if need_uninit {
            CoUninitialize();
        }
    }
}

enum VoiceCmd {
    SetActive(bool),
    PushFrame {
        sample_rate: u16,
        ulaw_bytes: Vec<u8>,
    },
    Shutdown,
}

struct WaveSlot {
    hdr: Box<WaveHdr>,
    pcm_bytes: Vec<u8>,
}

impl WaveSlot {
    fn new() -> Self {
        let mut pcm_bytes = vec![0u8; MAX_PCM_SLOT_BYTES];
        let hdr = Box::new(WaveHdr {
            lp_data: pcm_bytes.as_mut_ptr(),
            dw_buffer_length: 0,
            dw_bytes_recorded: 0,
            dw_user: 0,
            dw_flags: 0,
            dw_loops: 0,
            lp_next: null_mut(),
            reserved: 0,
        });
        Self { hdr, pcm_bytes }
    }
}

struct WinmmOutDevice {
    handle: *mut c_void,
    sample_rate: u16,
    slots: Vec<WaveSlot>,
    next_slot: usize,
}

impl WinmmOutDevice {
    fn open(sample_rate: u16) -> Option<Self> {
        let sr = u32::from(sample_rate.clamp(8_000, 48_000));
        let wfx = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: 1,
            n_samples_per_sec: sr,
            n_avg_bytes_per_sec: sr * 2,
            n_block_align: 2,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut handle: *mut c_void = null_mut();
        // SAFETY: `wfx` leży poprawnie na stosie, `CALLBACK_NULL` nie rejestruje żadnego callbacka.
        let rc = unsafe { waveOutOpen(&mut handle, WAVE_MAPPER, &wfx, 0, 0, CALLBACK_NULL) };
        if rc != MMSYSERR_NOERROR || handle.is_null() {
            warn!(
                rc,
                sample_rate, "Nie udało się otworzyć urządzenia waveOutOpen"
            );
            return None;
        }
        // Pełna głośność kanału WAVE aplikacji (nie zagłusza master, tylko maksymalizuje nasz strumień)
        unsafe {
            let _ = waveOutSetVolume(handle, 0xFFFF_FFFF);
        }
        let slots = (0..NUM_WAVE_SLOTS).map(|_| WaveSlot::new()).collect();
        Some(Self {
            handle,
            sample_rate,
            slots,
            next_slot: 0,
        })
    }

    fn write_pcm16(&mut self, samples: &[i16]) {
        if self.handle.is_null() || samples.is_empty() {
            return;
        }
        let needed_bytes = (samples.len() * 2).min(MAX_PCM_SLOT_BYTES);
        let sample_count = needed_bytes / 2;

        // Znajdź pierwszy bufor, który nie jest już w kolejce `waveOutWrite`.
        let mut chosen_idx = None;
        for attempt in 0..2 {
            for off in 0..self.slots.len() {
                let idx = (self.next_slot + off) % self.slots.len();
                if (self.slots[idx].hdr.dw_flags & WHDR_INQUEUE) == 0 {
                    chosen_idx = Some(idx);
                    break;
                }
            }
            if chosen_idx.is_some() || attempt > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }

        let Some(idx) = chosen_idx else {
            return;
        };
        self.next_slot = (idx + 1) % self.slots.len();

        let slot = &mut self.slots[idx];
        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        // SAFETY: Bufor nie ma flagi `WHDR_INQUEUE`; odprzygotowujemy poprzednią długość przed wpisaniem nowych próbek.
        unsafe {
            if (slot.hdr.dw_flags & WHDR_PREPARED) != 0 {
                let _ = waveOutUnprepareHeader(self.handle, &mut *slot.hdr, hdr_size);
            }
            for (i, &s) in samples[..sample_count].iter().enumerate() {
                let le = s.to_le_bytes();
                slot.pcm_bytes[i * 2] = le[0];
                slot.pcm_bytes[i * 2 + 1] = le[1];
            }
            slot.hdr.lp_data = slot.pcm_bytes.as_mut_ptr();
            slot.hdr.dw_buffer_length = needed_bytes as u32;
            slot.hdr.dw_flags = 0;

            if waveOutPrepareHeader(self.handle, &mut *slot.hdr, hdr_size) == MMSYSERR_NOERROR {
                let _ = waveOutWrite(self.handle, &mut *slot.hdr, hdr_size);
            }
        }
    }

    fn close(mut self) {
        self.close_inner();
    }

    fn close_inner(&mut self) {
        if self.handle.is_null() {
            return;
        }
        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        // SAFETY: `waveOutReset` natychmiast zwraca wszystkie kolejkowane bufory przed `Unprepare` i `Close`.
        unsafe {
            let _ = waveOutReset(self.handle);
            for slot in &mut self.slots {
                if (slot.hdr.dw_flags & WHDR_PREPARED) != 0 {
                    let _ = waveOutUnprepareHeader(self.handle, &mut *slot.hdr, hdr_size);
                }
            }
            let _ = waveOutClose(self.handle);
        }
        self.handle = null_mut();
    }
}

impl Drop for WinmmOutDevice {
    fn drop(&mut self) {
        self.close_inner();
    }
}

/// Kontroler niskolatencyjnego odtwarzacza głosu nauczyciela w sesji ucznia (`winmm.dll`).
/// Przy wyłączonym mikrofonie zajmuje 0% CPU i zamyka wszystkie uchwyty audio.
pub struct VoicePlayerController {
    active: Arc<AtomicBool>,
    tx: Option<SyncSender<VoiceCmd>>,
    join_handle: Option<JoinHandle<()>>,
}

impl VoicePlayerController {
    pub fn spawn() -> Self {
        let active = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel::<VoiceCmd>(16);
        let thread_active = active.clone();
        let join_handle = std::thread::Builder::new()
            .name("tablica-voice-out".to_string())
            .spawn(move || run_voice_playback_loop(thread_active, rx))
            .ok();

        Self {
            active,
            tx: Some(tx),
            join_handle,
        }
    }

    pub fn set_active(&self, enabled: bool) {
        let prev = self.active.swap(enabled, Ordering::SeqCst);
        if prev != enabled {
            info!(active = enabled, "Zmiana stanu odbioru głosu nauczyciela");
        }
        if let Some(ref tx) = self.tx {
            let _ = tx.try_send(VoiceCmd::SetActive(enabled));
        }
    }

    pub fn push_ulaw_frame(&self, _seq: u16, sample_rate: u16, ulaw_bytes: Vec<u8>) {
        if ulaw_bytes.is_empty() {
            return;
        }
        if !self.active.load(Ordering::Relaxed) {
            self.active.store(true, Ordering::SeqCst);
        }
        if let Some(ref tx) = self.tx {
            let _ = tx.try_send(VoiceCmd::PushFrame {
                sample_rate,
                ulaw_bytes,
            });
        }
    }
}

impl Drop for VoicePlayerController {
    fn drop(&mut self) {
        self.active.store(false, Ordering::SeqCst);
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(VoiceCmd::Shutdown);
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_voice_playback_loop(active: Arc<AtomicBool>, rx: Receiver<VoiceCmd>) {
    let mut device: Option<WinmmOutDevice> = None;
    let mut pcm_scratch: Vec<i16> = Vec::with_capacity(1024);
    let mut unmuted_for_session = false;
    let mut last_audio_at: Option<Instant> = None;

    loop {
        let msg = if device.is_some() {
            rx.recv_timeout(Duration::from_millis(300))
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };

        match msg {
            Ok(VoiceCmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(VoiceCmd::SetActive(enabled)) => {
                if enabled {
                    if !unmuted_for_session {
                        ensure_audio_output_audible_best_effort();
                        unmuted_for_session = true;
                    }
                    if device.is_none() {
                        device = WinmmOutDevice::open(VOICE_SAMPLE_RATE);
                    }
                    last_audio_at = Some(Instant::now());
                } else {
                    if let Some(dev) = device.take() {
                        dev.close();
                    }
                    unmuted_for_session = false;
                    last_audio_at = None;
                }
            }
            Ok(VoiceCmd::PushFrame {
                sample_rate,
                ulaw_bytes,
            }) => {
                if !active.load(Ordering::Relaxed) {
                    continue;
                }
                if !unmuted_for_session {
                    ensure_audio_output_audible_best_effort();
                    unmuted_for_session = true;
                }
                let target_sr = sample_rate.clamp(8_000, 48_000);
                if device.as_ref().map(|d| d.sample_rate) != Some(target_sr) {
                    if let Some(old) = device.take() {
                        old.close();
                    }
                    device = WinmmOutDevice::open(target_sr);
                }
                if let Some(ref mut dev) = device {
                    decode_ulaw_slice_to_pcm16(&ulaw_bytes, &mut pcm_scratch);
                    dev.write_pcm16(&pcm_scratch);
                    last_audio_at = Some(Instant::now());
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let timed_out = last_audio_at
                    .map(|t| t.elapsed().as_millis() >= IDLE_CLOSE_MS)
                    .unwrap_or(true);
                if !active.load(Ordering::Relaxed) || timed_out {
                    if let Some(dev) = device.take() {
                        dev.close();
                    }
                    unmuted_for_session = false;
                    last_audio_at = None;
                }
            }
        }
    }

    if let Some(dev) = device.take() {
        dev.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_slot_allocation_and_struct_sizes_match_win32_abi() {
        assert_eq!(std::mem::size_of::<WaveFormatEx>(), 18);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<WaveHdr>(), 48);

        let slot = WaveSlot::new();
        assert_eq!(slot.pcm_bytes.len(), MAX_PCM_SLOT_BYTES);
        assert_eq!(slot.hdr.lp_data, slot.pcm_bytes.as_ptr().cast_mut());
    }
}
