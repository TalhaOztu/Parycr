//! Annex-B NAL unit splitting, H.264/H.265/AV1 classifiers, and parameter-set caching.

use parycr_protocol::VideoCodec;

use crate::error::DecoderError;

/// A single Annex-B NAL unit sliced from an encoded byte buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NalUnit<'a> {
    /// Byte offset where the start code (`0x000001` or `0x00000001`) begins.
    pub start_offset: usize,
    /// Length of the start code (3 or 4 bytes).
    pub start_code_len: usize,
    /// NAL payload bytes immediately following the start code (excluding trailing start code).
    pub data: &'a [u8],
}

/// High-level H.264 NAL unit classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264NalType {
    Slice,
    Idr,
    Sei,
    Sps,
    Pps,
    Aud,
    Other(u8),
}

/// High-level H.265 (HEVC) NAL unit classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H265NalType {
    Vps,
    Sps,
    Pps,
    IdrWRadl,
    IdrNLp,
    Cra,
    Aud,
    Sei,
    Trail,
    Other(u8),
}

/// AV1 Open Bitstream Unit (OBU) types per the AV1 specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Av1ObuType {
    SequenceHeader,
    TemporalDelimiter,
    FrameHeader,
    TileGroup,
    Metadata,
    Frame,
    RedundantFrameHeader,
    TileList,
    Padding,
    Other(u8),
}

/// Parsed AV1 OBU header and payload slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Av1Obu<'a> {
    pub obu_type: Av1ObuType,
    pub raw_type: u8,
    pub has_extension: bool,
    pub has_size_field: bool,
    pub temporal_id: u8,
    pub spatial_id: u8,
    /// Payload bytes after the OBU header, optional extension byte, and optional LEB128 size.
    pub payload: &'a [u8],
    /// Complete raw OBU bytes including header, extension, size, and payload.
    pub full: &'a [u8],
}

/// Finds the next Annex-B start code (`0x000001` or `0x00000001`) at or after `from`.
fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                return Some((i, 3));
            }
            if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

/// Splits an Annex-B H.264 or H.265 buffer into individual NAL units.
pub fn split_annex_b(data: &[u8]) -> Vec<NalUnit<'_>> {
    let mut nals = Vec::new();
    let Some((mut start, mut sc_len)) = find_start_code(data, 0) else {
        return nals;
    };

    loop {
        let payload_start = start + sc_len;
        let next = find_start_code(data, payload_start);
        let payload_end = match next {
            Some((next_start, _)) => next_start,
            None => data.len(),
        };
        if payload_start < payload_end {
            nals.push(NalUnit {
                start_offset: start,
                start_code_len: sc_len,
                data: &data[payload_start..payload_end],
            });
        }
        match next {
            Some((next_start, next_sc_len)) => {
                start = next_start;
                sc_len = next_sc_len;
            }
            None => break,
        }
    }
    nals
}

/// Classifies an H.264 NAL unit (bytes starting at the NAL header, without start code).
pub fn classify_h264_nal(nal: &[u8]) -> Option<H264NalType> {
    let header = *nal.first()?;
    let nal_type = header & 0x1F;
    Some(match nal_type {
        1 => H264NalType::Slice,
        5 => H264NalType::Idr,
        6 => H264NalType::Sei,
        7 => H264NalType::Sps,
        8 => H264NalType::Pps,
        9 => H264NalType::Aud,
        other => H264NalType::Other(other),
    })
}

/// Classifies an H.265 NAL unit (bytes starting at the 2-byte NAL header, without start code).
pub fn classify_h265_nal(nal: &[u8]) -> Option<H265NalType> {
    if nal.len() < 2 {
        return None;
    }
    let nal_type = (nal[0] >> 1) & 0x3F;
    Some(match nal_type {
        0 | 1 => H265NalType::Trail,
        19 => H265NalType::IdrWRadl,
        20 => H265NalType::IdrNLp,
        21 => H265NalType::Cra,
        32 => H265NalType::Vps,
        33 => H265NalType::Sps,
        34 => H265NalType::Pps,
        35 => H265NalType::Aud,
        39 | 40 => H265NalType::Sei,
        other => H265NalType::Other(other),
    })
}

/// Reads an AV1 unsigned LEB128 integer, returning `(value, bytes_consumed)`.
fn read_leb128(data: &[u8]) -> Result<(usize, usize), DecoderError> {
    let mut value: u64 = 0;
    for (i, &byte) in data.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7F) << (i * 7);
        if (byte & 0x80) == 0 {
            let usize_val = usize::try_from(value)
                .map_err(|_| DecoderError::InvalidBitstream("OBU size overflows usize".into()))?;
            return Ok((usize_val, i + 1));
        }
    }
    Err(DecoderError::InvalidBitstream(
        "truncated or oversized LEB128 OBU size".into(),
    ))
}

/// Parses sequential AV1 OBUs from a packet or configuration buffer.
pub fn parse_av1_obus(data: &[u8]) -> Result<Vec<Av1Obu<'_>>, DecoderError> {
    let mut obus = Vec::new();
    let mut offset = 0;

    while offset < data.len() {
        let obu_start = offset;
        let header = data[offset];
        offset += 1;

        if (header & 0x80) != 0 {
            return Err(DecoderError::InvalidBitstream(
                "AV1 OBU forbidden bit is set".into(),
            ));
        }

        let raw_type = (header >> 3) & 0x0F;
        let has_extension = ((header >> 2) & 0x01) != 0;
        let has_size_field = ((header >> 1) & 0x01) != 0;

        let (temporal_id, spatial_id) = if has_extension {
            if offset >= data.len() {
                return Err(DecoderError::InvalidBitstream(
                    "truncated AV1 OBU extension header".into(),
                ));
            }
            let ext = data[offset];
            offset += 1;
            ((ext >> 5) & 0x07, (ext >> 3) & 0x03)
        } else {
            (0, 0)
        };

        let payload_end = if has_size_field {
            let (obu_size, leb_len) = read_leb128(&data[offset..])?;
            offset += leb_len;
            let end = offset
                .checked_add(obu_size)
                .ok_or_else(|| DecoderError::InvalidBitstream("AV1 OBU size overflow".into()))?;
            if end > data.len() {
                return Err(DecoderError::InvalidBitstream(
                    "AV1 OBU payload extends past packet boundary".into(),
                ));
            }
            end
        } else {
            data.len()
        };

        let obu_type = match raw_type {
            1 => Av1ObuType::SequenceHeader,
            2 => Av1ObuType::TemporalDelimiter,
            3 => Av1ObuType::FrameHeader,
            4 => Av1ObuType::TileGroup,
            5 => Av1ObuType::Metadata,
            6 => Av1ObuType::Frame,
            7 => Av1ObuType::RedundantFrameHeader,
            8 => Av1ObuType::TileList,
            15 => Av1ObuType::Padding,
            other => Av1ObuType::Other(other),
        };

        obus.push(Av1Obu {
            obu_type,
            raw_type,
            has_extension,
            has_size_field,
            temporal_id,
            spatial_id,
            payload: &data[offset..payload_end],
            full: &data[obu_start..payload_end],
        });

        offset = payload_end;
    }

    Ok(obus)
}

fn push_annex_b(dst: &mut Vec<u8>, nal: &[u8]) {
    dst.extend_from_slice(&[0, 0, 0, 1]);
    dst.extend_from_slice(nal);
}

/// Caches codec parameter sets (VPS/SPS/PPS or AV1 sequence header) so decoders
/// can prepend them cleanly to IDR/keyframe packets on re-initialization or recovery.
#[derive(Debug, Clone)]
pub struct ParameterSetCache {
    codec: VideoCodec,
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    av1_seq_hdr: Option<Vec<u8>>,
}

impl ParameterSetCache {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            vps: None,
            sps: None,
            pps: None,
            av1_seq_hdr: None,
        }
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    pub fn clear(&mut self) {
        self.vps = None;
        self.sps = None;
        self.pps = None;
        self.av1_seq_hdr = None;
    }

    pub fn has_parameter_sets(&self) -> bool {
        match self.codec {
            VideoCodec::H264 => self.sps.is_some() && self.pps.is_some(),
            VideoCodec::H265 => self.vps.is_some() && self.sps.is_some() && self.pps.is_some(),
            VideoCodec::Av1 => self.av1_seq_hdr.is_some(),
        }
    }

    /// Extracts and caches any parameter sets present in `data`.
    pub fn update_from_bytes(&mut self, data: &[u8]) {
        match self.codec {
            VideoCodec::H264 => {
                for nal in split_annex_b(data) {
                    match classify_h264_nal(nal.data) {
                        Some(H264NalType::Sps) => self.sps = Some(nal.data.to_vec()),
                        Some(H264NalType::Pps) => self.pps = Some(nal.data.to_vec()),
                        _ => {}
                    }
                }
            }
            VideoCodec::H265 => {
                for nal in split_annex_b(data) {
                    match classify_h265_nal(nal.data) {
                        Some(H265NalType::Vps) => self.vps = Some(nal.data.to_vec()),
                        Some(H265NalType::Sps) => self.sps = Some(nal.data.to_vec()),
                        Some(H265NalType::Pps) => self.pps = Some(nal.data.to_vec()),
                        _ => {}
                    }
                }
            }
            VideoCodec::Av1 => {
                if let Ok(obus) = parse_av1_obus(data) {
                    for obu in obus {
                        if obu.obu_type == Av1ObuType::SequenceHeader {
                            self.av1_seq_hdr = Some(obu.full.to_vec());
                        }
                    }
                }
            }
        }
    }

    /// Returns `true` if `data` contains an IDR/CRA/keyframe unit for this codec.
    pub fn is_key_frame(&self, data: &[u8]) -> bool {
        match self.codec {
            VideoCodec::H264 => split_annex_b(data)
                .iter()
                .any(|nal| matches!(classify_h264_nal(nal.data), Some(H264NalType::Idr))),
            VideoCodec::H265 => split_annex_b(data).iter().any(|nal| {
                matches!(
                    classify_h265_nal(nal.data),
                    Some(H265NalType::IdrWRadl | H265NalType::IdrNLp | H265NalType::Cra)
                )
            }),
            VideoCodec::Av1 => parse_av1_obus(data)
                .map(|obus| {
                    let has_seq = obus
                        .iter()
                        .any(|o| o.obu_type == Av1ObuType::SequenceHeader);
                    let has_frame = obus
                        .iter()
                        .any(|o| matches!(o.obu_type, Av1ObuType::Frame | Av1ObuType::FrameHeader));
                    has_seq && has_frame
                })
                .unwrap_or(false),
        }
    }

    /// Returns `true` if `data` consists strictly of parameter-set/config units.
    pub fn is_config_only(&self, data: &[u8]) -> bool {
        if data.is_empty() {
            return false;
        }
        match self.codec {
            VideoCodec::H264 => {
                let nals = split_annex_b(data);
                !nals.is_empty()
                    && nals.iter().all(|nal| {
                        matches!(
                            classify_h264_nal(nal.data),
                            Some(
                                H264NalType::Sps
                                    | H264NalType::Pps
                                    | H264NalType::Aud
                                    | H264NalType::Sei
                            )
                        )
                    })
            }
            VideoCodec::H265 => {
                let nals = split_annex_b(data);
                !nals.is_empty()
                    && nals.iter().all(|nal| {
                        matches!(
                            classify_h265_nal(nal.data),
                            Some(
                                H265NalType::Vps
                                    | H265NalType::Sps
                                    | H265NalType::Pps
                                    | H265NalType::Aud
                                    | H265NalType::Sei
                            )
                        )
                    })
            }
            VideoCodec::Av1 => parse_av1_obus(data)
                .map(|obus| {
                    !obus.is_empty()
                        && obus.iter().all(|o| {
                            matches!(
                                o.obu_type,
                                Av1ObuType::SequenceHeader
                                    | Av1ObuType::TemporalDelimiter
                                    | Av1ObuType::Metadata
                            )
                        })
                })
                .unwrap_or(false),
        }
    }

    /// Updates cached parameter sets from `packet`, and if `packet` is an IDR/keyframe
    /// (or `force_prepend` is set) without inline parameter sets, writes cached sets
    /// followed by `packet` into `scratch` and returns it.
    pub fn prepare_packet_into<'a>(
        &mut self,
        packet: &'a [u8],
        force_prepend: bool,
        scratch: &'a mut Vec<u8>,
    ) -> &'a [u8] {
        let mut has_vps = false;
        let mut has_sps = false;
        let mut has_pps = false;
        let mut has_seq = false;
        let mut is_idr = false;

        match self.codec {
            VideoCodec::H264 => {
                for nal in split_annex_b(packet) {
                    match classify_h264_nal(nal.data) {
                        Some(H264NalType::Sps) => {
                            has_sps = true;
                            self.sps = Some(nal.data.to_vec());
                        }
                        Some(H264NalType::Pps) => {
                            has_pps = true;
                            self.pps = Some(nal.data.to_vec());
                        }
                        Some(H264NalType::Idr) => is_idr = true,
                        _ => {}
                    }
                }
                if (is_idr || force_prepend) && (!has_sps || !has_pps) {
                    if let (Some(sps), Some(pps)) = (&self.sps, &self.pps) {
                        scratch.clear();
                        if !has_sps {
                            push_annex_b(scratch, sps);
                        }
                        if !has_pps {
                            push_annex_b(scratch, pps);
                        }
                        scratch.extend_from_slice(packet);
                        return scratch.as_slice();
                    }
                }
            }
            VideoCodec::H265 => {
                for nal in split_annex_b(packet) {
                    match classify_h265_nal(nal.data) {
                        Some(H265NalType::Vps) => {
                            has_vps = true;
                            self.vps = Some(nal.data.to_vec());
                        }
                        Some(H265NalType::Sps) => {
                            has_sps = true;
                            self.sps = Some(nal.data.to_vec());
                        }
                        Some(H265NalType::Pps) => {
                            has_pps = true;
                            self.pps = Some(nal.data.to_vec());
                        }
                        Some(H265NalType::IdrWRadl | H265NalType::IdrNLp | H265NalType::Cra) => {
                            is_idr = true;
                        }
                        _ => {}
                    }
                }
                if (is_idr || force_prepend) && (!has_vps || !has_sps || !has_pps) {
                    if let (Some(vps), Some(sps), Some(pps)) = (&self.vps, &self.sps, &self.pps) {
                        scratch.clear();
                        if !has_vps {
                            push_annex_b(scratch, vps);
                        }
                        if !has_sps {
                            push_annex_b(scratch, sps);
                        }
                        if !has_pps {
                            push_annex_b(scratch, pps);
                        }
                        scratch.extend_from_slice(packet);
                        return scratch.as_slice();
                    }
                }
            }
            VideoCodec::Av1 => {
                let mut has_frame = false;
                if let Ok(obus) = parse_av1_obus(packet) {
                    for obu in obus {
                        match obu.obu_type {
                            Av1ObuType::SequenceHeader => {
                                has_seq = true;
                                self.av1_seq_hdr = Some(obu.full.to_vec());
                            }
                            Av1ObuType::Frame | Av1ObuType::FrameHeader => has_frame = true,
                            _ => {}
                        }
                    }
                }
                if (has_frame || force_prepend) && !has_seq {
                    if let Some(seq) = &self.av1_seq_hdr {
                        scratch.clear();
                        scratch.extend_from_slice(seq);
                        scratch.extend_from_slice(packet);
                        return scratch.as_slice();
                    }
                }
            }
        }

        packet
    }

    /// Prepends cached parameter sets to `packet` if needed and returns an owned `Vec<u8>`.
    pub fn prepare_keyframe_packet(&mut self, packet: &[u8], force_prepend: bool) -> Vec<u8> {
        let mut scratch = Vec::new();
        let slice = self.prepare_packet_into(packet, force_prepend, &mut scratch);
        slice.to_vec()
    }
}
