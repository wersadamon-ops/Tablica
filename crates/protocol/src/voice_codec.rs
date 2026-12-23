use crate::SharedError;

/// Magiczny nagłówek binarnej ramki audio Nauczyciel -> Serwer -> Uczniowie.
pub const VOICE_PACKET_MAGIC: u8 = 0x03;
/// Identyfikator kodeka ITU-T G.711 μ-law (8 bitów na próbkę).
pub const VOICE_CODEC_ULAW: u8 = 0x01;
/// Docelowa częstotliwość próbkowania głosu (16 kHz — czysta mowa, ~16 KB/s).
pub const VOICE_SAMPLE_RATE: u16 = 16_000;
/// Liczba próbek w jednej ramce 20 ms przy 16 kHz.
pub const VOICE_SAMPLES_PER_FRAME: usize = 320;
/// Rozmiar nagłówka binarnej ramki audio WebSocket (`/ws/teacher`).
pub const VOICE_WS_HEADER_LEN: usize = 8;
/// Maksymalny dozwolony rozmiar ładunku pojedynczego pakietu audio.
pub const VOICE_MAX_PAYLOAD_BYTES: usize = 4096;

/// Zdekodowana ramka audio z nagłówka binarnego WebSocket `/ws/teacher`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedVoiceWsPacket<'a> {
    pub codec: u8,
    pub seq: u16,
    pub sample_rate: u16,
    pub payload: &'a [u8],
}

/// Koduje pojedynczą próbkę 16-bit PCM do 8-bitowej próbki G.711 μ-law.
#[inline]
pub fn encode_pcm16_to_ulaw(sample: i16) -> u8 {
    const BIAS: i32 = 0x84;
    const CLIP: i32 = 32635;

    let mut s = i32::from(sample);
    let sign = if s < 0 {
        s = s.saturating_neg();
        0x80u8
    } else {
        0x00u8
    };
    if s > CLIP {
        s = CLIP;
    }
    s += BIAS;

    let mut exponent = 7u8;
    let mut exp_mask = 0x4000i32;
    while exponent > 0 && (s & exp_mask) == 0 {
        exponent -= 1;
        exp_mask >>= 1;
    }
    let mantissa = ((s >> (exponent + 3)) & 0x0F) as u8;
    !(sign | (exponent << 4) | mantissa)
}

/// Dekoduje pojedynczy bajt G.711 μ-law do liniowej próbki 16-bit PCM.
#[inline]
pub const fn decode_ulaw_to_pcm16(ulaw: u8) -> i16 {
    let inverted = !ulaw;
    let sign = inverted & 0x80;
    let exponent = ((inverted >> 4) & 0x07) as i32;
    let mantissa = (inverted & 0x0F) as i32;
    let mut magnitude = ((mantissa << 3) + 0x84) << exponent;
    magnitude -= 0x84;
    if sign != 0 {
        -(magnitude as i16)
    } else {
        magnitude as i16
    }
}

const fn build_ulaw_decode_table() -> [i16; 256] {
    let mut table = [0i16; 256];
    let mut i = 0usize;
    while i < 256 {
        table[i] = decode_ulaw_to_pcm16(i as u8);
        i += 1;
    }
    table
}

/// Tablica look-up G.711 μ-law -> PCM16 zapewniająca dekodowanie O(1) bez rozgałęzień.
pub const ULAW_DECODE_TABLE: [i16; 256] = build_ulaw_decode_table();

/// Koduje wycinek próbek 16-bit PCM do bufora μ-law (nadpisuje zawartość `out`).
pub fn encode_pcm16_slice_to_ulaw(pcm: &[i16], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(pcm.len());
    for &sample in pcm {
        out.push(encode_pcm16_to_ulaw(sample));
    }
}

/// Dekoduje bajty G.711 μ-law do bufora 16-bit PCM (nadpisuje zawartość `out`).
pub fn decode_ulaw_slice_to_pcm16(ulaw: &[u8], out: &mut Vec<i16>) {
    out.clear();
    out.reserve(ulaw.len());
    for &b in ulaw {
        out.push(ULAW_DECODE_TABLE[b as usize]);
    }
}

/// Pakuje nagłówek binarny WebSocket (`/ws/teacher`) + ładunek audio:
/// `[0x03, codec, seq_le_u16, sample_rate_le_u16, len_le_u16, ...payload]`.
pub fn pack_voice_ws_packet(
    codec: u8,
    seq: u16,
    sample_rate: u16,
    payload: &[u8],
) -> Result<Vec<u8>, SharedError> {
    if payload.len() > VOICE_MAX_PAYLOAD_BYTES {
        return Err(SharedError::FrameTooLarge(payload.len()));
    }
    let len_u16 =
        u16::try_from(payload.len()).map_err(|_| SharedError::FrameTooLarge(payload.len()))?;
    let mut out = Vec::with_capacity(VOICE_WS_HEADER_LEN + payload.len());
    out.push(VOICE_PACKET_MAGIC);
    out.push(codec);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&len_u16.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Parsuje i waliduje binarną ramkę audio z `/ws/teacher`.
pub fn parse_voice_ws_packet(data: &[u8]) -> Option<DecodedVoiceWsPacket<'_>> {
    if data.len() < VOICE_WS_HEADER_LEN {
        return None;
    }
    if data[0] != VOICE_PACKET_MAGIC || data[1] != VOICE_CODEC_ULAW {
        return None;
    }
    let seq = u16::from_le_bytes([data[2], data[3]]);
    let sample_rate = u16::from_le_bytes([data[4], data[5]]);
    let declared_len = u16::from_le_bytes([data[6], data[7]]) as usize;
    if !(8_000..=48_000).contains(&sample_rate)
        || declared_len == 0
        || declared_len > VOICE_MAX_PAYLOAD_BYTES
        || data.len() < VOICE_WS_HEADER_LEN + declared_len
    {
        return None;
    }
    Some(DecodedVoiceWsPacket {
        codec: data[1],
        seq,
        sample_rate,
        payload: &data[VOICE_WS_HEADER_LEN..VOICE_WS_HEADER_LEN + declared_len],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ulaw_roundtrip_preserves_silence_peaks_and_sine_wave() {
        assert_eq!(decode_ulaw_to_pcm16(encode_pcm16_to_ulaw(0)), 0);

        let max_dec = decode_ulaw_to_pcm16(encode_pcm16_to_ulaw(i16::MAX));
        let min_dec = decode_ulaw_to_pcm16(encode_pcm16_to_ulaw(i16::MIN));
        assert!(max_dec > 31_000, "max_dec={max_dec}");
        assert!(min_dec < -31_000, "min_dec={min_dec}");

        // Sinusoida 440 Hz @ 16 kHz (320 próbek)
        let mut pcm = Vec::with_capacity(VOICE_SAMPLES_PER_FRAME);
        for i in 0..VOICE_SAMPLES_PER_FRAME {
            let phase = (2.0 * std::f64::consts::PI * 440.0 * (i as f64)) / 16_000.0;
            pcm.push((phase.sin() * 14_000.0) as i16);
        }
        let mut encoded = Vec::new();
        encode_pcm16_slice_to_ulaw(&pcm, &mut encoded);
        assert_eq!(encoded.len(), VOICE_SAMPLES_PER_FRAME);

        let mut decoded = Vec::new();
        decode_ulaw_slice_to_pcm16(&encoded, &mut decoded);
        assert_eq!(decoded.len(), pcm.len());

        let max_err = pcm
            .iter()
            .zip(decoded.iter())
            .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
            .max()
            .unwrap_or(0);
        assert!(
            max_err < 1024,
            "Zbyt duży błąd kwantyzacji μ-law: {max_err}"
        );
    }

    #[test]
    fn voice_ws_packet_pack_and_parse_validates_bounds() {
        let payload = vec![0x7F_u8; VOICE_SAMPLES_PER_FRAME];
        let pkt =
            pack_voice_ws_packet(VOICE_CODEC_ULAW, 42, VOICE_SAMPLE_RATE, &payload).expect("pack");
        assert_eq!(pkt.len(), VOICE_WS_HEADER_LEN + payload.len());

        let parsed = parse_voice_ws_packet(&pkt).expect("valid packet");
        assert_eq!(parsed.codec, VOICE_CODEC_ULAW);
        assert_eq!(parsed.seq, 42);
        assert_eq!(parsed.sample_rate, 16_000);
        assert_eq!(parsed.payload, payload.as_slice());

        // Błędy brzegowe: obcięty pakiet, zły magic, zły sample_rate
        assert!(parse_voice_ws_packet(&pkt[..7]).is_none());
        assert!(parse_voice_ws_packet(&pkt[..pkt.len() - 1]).is_none());
        let mut bad_magic = pkt.clone();
        bad_magic[0] = 0x01;
        assert!(parse_voice_ws_packet(&bad_magic).is_none());
        let mut bad_rate = pkt;
        bad_rate[4] = 100;
        bad_rate[5] = 0;
        assert!(parse_voice_ws_packet(&bad_rate).is_none());
    }
}
