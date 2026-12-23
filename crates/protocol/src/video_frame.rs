use bytes::{BufMut, Bytes, BytesMut};

use crate::protocol::ImageFormat;

/// Magiczny bajt ramki binarnej wideo wysyłanej z serwera do panelu nauczyciela/moderatora (`/ws/teacher`, `/ws/teacher/video`, `/ws/moderator`).
pub const TEACHER_VIDEO_FRAME_MAGIC: u8 = 0x01;

/// Magiczny bajt ramki binarnej wideo wysyłanej przez agenta na dedykowany kanał `/ws/agent/video`.
pub const AGENT_VIDEO_FRAME_MAGIC: u8 = 0x02;

/// Stały rozmiar nagłówka binarnej ramki wideo (zarówno dla `0x01`, jak i `0x02`).
pub const VIDEO_FRAME_HEADER_LEN: usize = 8;

/// Zdekodowana ramka wideo z kanału nauczyciela/moderatora (magic `0x01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedTeacherVideoFrame<'a> {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub is_keyframe: bool,
    pub station_id: &'a str,
    pub payload: &'a [u8],
}

/// Zdekodowana ramka wideo z dedykowanego kanału agenta `/ws/agent/video` (magic `0x02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedAgentVideoFrame<'a> {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub is_keyframe: bool,
    pub payload: &'a [u8],
}

#[inline]
const fn image_format_to_byte(format: ImageFormat) -> u8 {
    match format {
        ImageFormat::Jpeg => 0,
        ImageFormat::WebP => 1,
        ImageFormat::TileDelta => 2,
    }
}

#[inline]
const fn byte_to_image_format(b: u8) -> Option<ImageFormat> {
    match b {
        0 => Some(ImageFormat::Jpeg),
        1 => Some(ImageFormat::WebP),
        2 => Some(ImageFormat::TileDelta),
        _ => None,
    }
}

/// Koduje ramkę obrazu wideo do 8-bajtowego nagłówka binarnego WebSocket dla panelu nauczyciela (`0x01`):
/// `[0x01, fmt(0=Jpeg,1=WebP,2=TileDelta), w_lo, w_hi, h_lo, h_hi, flags(bit0=keyframe), sid_len]` + `sid_utf8` + `payload`.
pub fn encode_teacher_binary_frame(
    station_id: &str,
    width: u32,
    height: u32,
    format: ImageFormat,
    is_keyframe: bool,
    raw_bytes: &[u8],
) -> Option<Bytes> {
    let sid_bytes = station_id.as_bytes();
    let sid_len = u8::try_from(sid_bytes.len()).ok()?;
    let w = u16::try_from(width.min(u16::MAX as u32)).unwrap_or(u16::MAX);
    let h = u16::try_from(height.min(u16::MAX as u32)).unwrap_or(u16::MAX);
    let format_byte = image_format_to_byte(format);
    let flags: u8 = if is_keyframe { 1 } else { 0 };

    let mut out =
        BytesMut::with_capacity(VIDEO_FRAME_HEADER_LEN + sid_bytes.len() + raw_bytes.len());
    out.put_u8(TEACHER_VIDEO_FRAME_MAGIC);
    out.put_u8(format_byte);
    out.put_u16_le(w);
    out.put_u16_le(h);
    out.put_u8(flags);
    out.put_u8(sid_len);
    out.put_slice(sid_bytes);
    out.put_slice(raw_bytes);
    Some(out.freeze())
}

/// Dekoduje ramkę binarną wideo z kanału nauczyciela/moderatora (magic `0x01`).
pub fn decode_teacher_binary_frame(data: &[u8]) -> Option<DecodedTeacherVideoFrame<'_>> {
    if data.len() < VIDEO_FRAME_HEADER_LEN || data[0] != TEACHER_VIDEO_FRAME_MAGIC {
        return None;
    }
    let format = byte_to_image_format(data[1])?;
    let width = u32::from(u16::from_le_bytes([data[2], data[3]]));
    let height = u32::from(u16::from_le_bytes([data[4], data[5]]));
    let is_keyframe = (data[6] & 0x01) != 0;
    let sid_len = data[7] as usize;
    let payload_offset = VIDEO_FRAME_HEADER_LEN + sid_len;
    if payload_offset > data.len() {
        return None;
    }
    let station_id = std::str::from_utf8(&data[VIDEO_FRAME_HEADER_LEN..payload_offset]).ok()?;
    Some(DecodedTeacherVideoFrame {
        format,
        width,
        height,
        is_keyframe,
        station_id,
        payload: &data[payload_offset..],
    })
}

/// Szybko wyodrębnia `station_id` z ramki `0x01` bez alokacji.
pub fn extract_station_id_from_teacher_frame(data: &[u8]) -> Option<&str> {
    if data.len() <= VIDEO_FRAME_HEADER_LEN || data[0] != TEACHER_VIDEO_FRAME_MAGIC {
        return None;
    }
    let sid_len = data[7] as usize;
    let end = VIDEO_FRAME_HEADER_LEN + sid_len;
    if end > data.len() {
        return None;
    }
    std::str::from_utf8(&data[VIDEO_FRAME_HEADER_LEN..end]).ok()
}

/// Koduje ramkę obrazu wideo do 8-bajtowego nagłówka binarnego dla kanału `/ws/agent/video` (`0x02`):
/// `[0x02, fmt(0=Jpeg,1=WebP,2=TileDelta), w_lo, w_hi, h_lo, h_hi, flags(bit0=keyframe), 0x00]` + `payload`.
pub fn encode_agent_binary_frame(
    width: u32,
    height: u32,
    format: ImageFormat,
    is_keyframe: bool,
    raw_bytes: &[u8],
) -> Bytes {
    let w = u16::try_from(width.min(u16::MAX as u32)).unwrap_or(u16::MAX);
    let h = u16::try_from(height.min(u16::MAX as u32)).unwrap_or(u16::MAX);
    let format_byte = image_format_to_byte(format);
    let flags: u8 = if is_keyframe { 1 } else { 0 };

    let mut out = BytesMut::with_capacity(VIDEO_FRAME_HEADER_LEN + raw_bytes.len());
    out.put_u8(AGENT_VIDEO_FRAME_MAGIC);
    out.put_u8(format_byte);
    out.put_u16_le(w);
    out.put_u16_le(h);
    out.put_u8(flags);
    out.put_u8(0x00);
    out.put_slice(raw_bytes);
    out.freeze()
}

/// Dekoduje ramkę binarną wideo z kanału `/ws/agent/video` (magic `0x02`).
pub fn decode_agent_binary_frame(data: &[u8]) -> Option<DecodedAgentVideoFrame<'_>> {
    if data.len() < VIDEO_FRAME_HEADER_LEN || data[0] != AGENT_VIDEO_FRAME_MAGIC || data[7] != 0x00
    {
        return None;
    }
    let format = byte_to_image_format(data[1])?;
    let width = u32::from(u16::from_le_bytes([data[2], data[3]]));
    let height = u32::from(u16::from_le_bytes([data[4], data[5]]));
    let is_keyframe = (data[6] & 0x01) != 0;
    Some(DecodedAgentVideoFrame {
        format,
        width,
        height,
        is_keyframe,
        payload: &data[VIDEO_FRAME_HEADER_LEN..],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teacher_binary_frame_roundtrip_and_validation() {
        let payload = b"\xFF\xD8\xFF\xE0JPEGDATA";
        let pkt = encode_teacher_binary_frame(
            "stanowisko_01",
            1920,
            1080,
            ImageFormat::Jpeg,
            true,
            payload,
        )
        .expect("encode teacher frame");

        assert_eq!(pkt[0], TEACHER_VIDEO_FRAME_MAGIC);
        assert_eq!(pkt[1], 0);
        assert_eq!(pkt[6], 1);
        assert_eq!(pkt[7] as usize, "stanowisko_01".len());

        let dec = decode_teacher_binary_frame(&pkt).expect("decode teacher frame");
        assert_eq!(dec.format, ImageFormat::Jpeg);
        assert_eq!(dec.width, 1920);
        assert_eq!(dec.height, 1080);
        assert!(dec.is_keyframe);
        assert_eq!(dec.station_id, "stanowisko_01");
        assert_eq!(dec.payload, payload);
        assert_eq!(
            extract_station_id_from_teacher_frame(&pkt),
            Some("stanowisko_01")
        );

        let webp_pkt =
            encode_teacher_binary_frame("pc_02", 640, 360, ImageFormat::WebP, false, b"RIFFWEBP")
                .expect("webp");
        let dec_webp = decode_teacher_binary_frame(&webp_pkt).expect("dec webp");
        assert_eq!(dec_webp.format, ImageFormat::WebP);
        assert!(!dec_webp.is_keyframe);

        let td_pkt =
            encode_teacher_binary_frame("pc_03", 1600, 900, ImageFormat::TileDelta, false, b"TDT1")
                .expect("td");
        let dec_td = decode_teacher_binary_frame(&td_pkt).expect("dec td");
        assert_eq!(dec_td.format, ImageFormat::TileDelta);

        // Zbyt długi station_id (> 255 B)
        let too_long_sid = "a".repeat(256);
        assert!(encode_teacher_binary_frame(
            &too_long_sid,
            100,
            100,
            ImageFormat::Jpeg,
            true,
            b"x"
        )
        .is_none());

        // Błędne nagłówki / obcięte ramki
        assert!(decode_teacher_binary_frame(&pkt[..7]).is_none());
        let mut bad_magic = pkt.to_vec();
        bad_magic[0] = 0x02;
        assert!(decode_teacher_binary_frame(&bad_magic).is_none());
        let mut bad_fmt = pkt.to_vec();
        bad_fmt[1] = 9;
        assert!(decode_teacher_binary_frame(&bad_fmt).is_none());
        let mut bad_sid_len = pkt.to_vec();
        bad_sid_len[7] = 250;
        assert!(decode_teacher_binary_frame(&bad_sid_len).is_none());
    }

    #[test]
    fn agent_binary_frame_roundtrip_and_validation() {
        let payload = b"TDT1_PAYLOAD";
        let pkt = encode_agent_binary_frame(1600, 900, ImageFormat::TileDelta, true, payload);

        assert_eq!(pkt[0], AGENT_VIDEO_FRAME_MAGIC);
        assert_eq!(pkt[1], 2);
        assert_eq!(pkt[6], 1);
        assert_eq!(pkt[7], 0x00);

        let dec = decode_agent_binary_frame(&pkt).expect("decode agent frame");
        assert_eq!(dec.format, ImageFormat::TileDelta);
        assert_eq!(dec.width, 1600);
        assert_eq!(dec.height, 900);
        assert!(dec.is_keyframe);
        assert_eq!(dec.payload, payload);

        assert!(decode_agent_binary_frame(&pkt[..7]).is_none());
        let mut bad_reserved = pkt.to_vec();
        bad_reserved[7] = 0x01;
        assert!(decode_agent_binary_frame(&bad_reserved).is_none());
        let mut bad_magic = pkt.to_vec();
        bad_magic[0] = 0x01;
        assert!(decode_agent_binary_frame(&bad_magic).is_none());
    }
}
