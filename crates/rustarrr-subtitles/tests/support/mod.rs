#![allow(dead_code)]

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

fn ebml_vint_size(len: usize) -> Vec<u8> {
    if len < 0x7f {
        vec![0x80 | (len as u8)]
    } else if len < 0x3fff {
        let v = 0x4000u16 | (len as u16);
        v.to_be_bytes().to_vec()
    } else if len < 0x1f_ffff {
        let v = 0x20_0000u32 | (len as u32);
        v.to_be_bytes()[1..].to_vec()
    } else {
        let v = 0x1000_0000u32 | (len as u32);
        v.to_be_bytes().to_vec()
    }
}

fn ebml_elem(id: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 4 + payload.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&ebml_vint_size(payload.len()));
    out.extend_from_slice(payload);
    out
}

fn ebml_uint(id: &[u8], val: u64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let first_nz = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    ebml_elem(id, &bytes[first_nz..])
}

fn ebml_str(id: &[u8], s: &str) -> Vec<u8> {
    ebml_elem(id, s.as_bytes())
}

pub struct SyntheticMkvSubTrack<'a> {
    pub track_number: u64,
    pub codec_id: &'a str,
    pub language: &'a str,
    pub name: Option<&'a str>,
    pub forced: bool,
    pub default: bool,
    pub commentary: bool,
    pub zlib_compress: bool,
    pub blocks: Vec<(u64, u64, Vec<u8>)>,
}

pub fn build_synthetic_subtitle_mkv(tracks: &[SyntheticMkvSubTrack<'_>]) -> Vec<u8> {
    let mut header_body = Vec::new();
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0x86], 1));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0xf7], 1));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0xf2], 4));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0xf3], 8));
    header_body.extend_from_slice(&ebml_str(&[0x42, 0x82], "matroska"));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0x87], 4));
    header_body.extend_from_slice(&ebml_uint(&[0x42, 0x85], 2));
    let ebml_hdr = ebml_elem(&[0x1a, 0x45, 0xdf, 0xa3], &header_body);

    let mut info_body = Vec::new();
    info_body.extend_from_slice(&ebml_uint(&[0x2a, 0xd7, 0xb1], 1_000_000));
    info_body.extend_from_slice(&ebml_str(&[0x4d, 0x80], "rustarrr-test"));
    info_body.extend_from_slice(&ebml_str(&[0x57, 0x41], "rustarrr-test"));
    let info = ebml_elem(&[0x15, 0x49, 0xa9, 0x66], &info_body);

    let mut tracks_body = Vec::new();
    for track in tracks {
        let mut entry = Vec::new();
        entry.extend_from_slice(&ebml_uint(&[0xd7], track.track_number));
        entry.extend_from_slice(&ebml_uint(&[0x73, 0xc5], track.track_number + 100));
        entry.extend_from_slice(&ebml_uint(&[0x83], 17));
        entry.extend_from_slice(&ebml_str(&[0x86], track.codec_id));
        entry.extend_from_slice(&ebml_str(&[0x22, 0xb5, 0x9c], track.language));
        entry.extend_from_slice(&ebml_uint(&[0x88], u64::from(track.default)));
        entry.extend_from_slice(&ebml_uint(&[0x55, 0xaa], u64::from(track.forced)));
        if track.commentary {
            entry.extend_from_slice(&ebml_uint(&[0x55, 0xbc], 1));
        }
        if let Some(name) = track.name {
            entry.extend_from_slice(&ebml_str(&[0x53, 0x6e], name));
        }
        if track.zlib_compress {
            let comp = ebml_elem(&[0x50, 0x34], &ebml_uint(&[0x42, 0x54], 0));
            let enc = ebml_elem(&[0x62, 0x40], &comp);
            let encs = ebml_elem(&[0x6d, 0x80], &enc);
            entry.extend_from_slice(&encs);
        }
        tracks_body.extend_from_slice(&ebml_elem(&[0xae], &entry));
    }
    let tracks_el = ebml_elem(&[0x16, 0x54, 0xae, 0x6b], &tracks_body);

    let mut all_blocks: Vec<(u64, u64, u64, Vec<u8>)> = Vec::new();
    for track in tracks {
        for (start_ms, dur_ms, raw) in &track.blocks {
            let payload = if track.zlib_compress {
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
                enc.write_all(raw).expect("zlib write");
                enc.finish().expect("zlib finish")
            } else {
                raw.clone()
            };
            all_blocks.push((*start_ms, *dur_ms, track.track_number, payload));
        }
    }
    all_blocks.sort_by_key(|b| b.0);

    let mut clusters = Vec::new();
    for (start_ms, dur_ms, track_num, payload) in all_blocks {
        let mut block_bytes = Vec::with_capacity(4 + payload.len());
        block_bytes.push(0x80 | (track_num as u8));
        block_bytes.extend_from_slice(&0i16.to_be_bytes());
        block_bytes.push(0x00);
        block_bytes.extend_from_slice(&payload);

        let mut bg = Vec::new();
        bg.extend_from_slice(&ebml_elem(&[0xa1], &block_bytes));
        bg.extend_from_slice(&ebml_uint(&[0x9b], dur_ms));
        let block_group = ebml_elem(&[0xa0], &bg);

        let mut cluster_body = Vec::new();
        cluster_body.extend_from_slice(&ebml_uint(&[0xe7], start_ms));
        cluster_body.extend_from_slice(&block_group);
        clusters.extend_from_slice(&ebml_elem(&[0x1f, 0x43, 0xb6, 0x75], &cluster_body));
    }

    let mut seg_body = Vec::new();
    seg_body.extend_from_slice(&info);
    seg_body.extend_from_slice(&tracks_el);
    seg_body.extend_from_slice(&clusters);
    let segment = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &seg_body);

    let mut mkv = Vec::new();
    mkv.extend_from_slice(&ebml_hdr);
    mkv.extend_from_slice(&segment);
    mkv
}

fn mp4_box(btype: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(btype);
    out.extend_from_slice(payload);
    out
}

fn pack_iso_639_2(lang: &[u8; 3]) -> u16 {
    let a = u16::from(lang[0].saturating_sub(0x60)) & 0x1f;
    let b = u16::from(lang[1].saturating_sub(0x60)) & 0x1f;
    let c = u16::from(lang[2].saturating_sub(0x60)) & 0x1f;
    (a << 10) | (b << 5) | c
}

pub fn build_synthetic_tx3g_mp4(lang: &[u8; 3], cues: &[(u32, &str)]) -> Vec<u8> {
    build_synthetic_tx3g_mp4_with_flags(lang, 0, cues)
}

pub fn build_synthetic_tx3g_mp4_with_flags(
    lang: &[u8; 3],
    display_flags: u32,
    cues: &[(u32, &str)],
) -> Vec<u8> {
    let mut ftyp_payload = Vec::new();
    ftyp_payload.extend_from_slice(b"isom");
    ftyp_payload.extend_from_slice(&0x200u32.to_be_bytes());
    ftyp_payload.extend_from_slice(b"isommp42");
    let ftyp = mp4_box(b"ftyp", &ftyp_payload);

    let mut mdat_payload = Vec::new();
    let mut sample_sizes = Vec::new();
    let mut durations = Vec::new();
    for (dur_ms, text) in cues {
        let tb = text.as_bytes();
        let mut sample = Vec::with_capacity(2 + tb.len());
        sample.extend_from_slice(&(tb.len() as u16).to_be_bytes());
        sample.extend_from_slice(tb);
        sample_sizes.push(sample.len() as u32);
        durations.push(*dur_ms);
        mdat_payload.extend_from_slice(&sample);
    }
    let mdat_data_offset = (ftyp.len() + 8) as u32;
    let mdat = mp4_box(b"mdat", &mdat_payload);

    let mut tkhd_body = vec![0u8; 84];
    tkhd_body[12..16].copy_from_slice(&1u32.to_be_bytes());
    let tkhd = mp4_box(b"tkhd", &tkhd_body);

    let mut mdhd_body = vec![0u8; 24];
    mdhd_body[12..16].copy_from_slice(&1000u32.to_be_bytes());
    let total_dur: u32 = durations.iter().copied().sum();
    mdhd_body[16..20].copy_from_slice(&total_dur.to_be_bytes());
    mdhd_body[20..22].copy_from_slice(&pack_iso_639_2(lang).to_be_bytes());
    let mdhd = mp4_box(b"mdhd", &mdhd_body);

    let mut hdlr_body = vec![0u8; 24];
    hdlr_body[8..12].copy_from_slice(b"sbtl");
    hdlr_body.extend_from_slice(b"Full Dialogue\0");
    let hdlr = mp4_box(b"hdlr", &hdlr_body);

    let mut stsd_body = Vec::new();
    stsd_body.extend_from_slice(&0u32.to_be_bytes());
    stsd_body.extend_from_slice(&1u32.to_be_bytes());
    stsd_body.extend_from_slice(&20u32.to_be_bytes());
    stsd_body.extend_from_slice(b"tx3g");
    stsd_body.extend_from_slice(&[0u8; 8]);
    stsd_body.extend_from_slice(&display_flags.to_be_bytes());
    let stsd = mp4_box(b"stsd", &stsd_body);

    let mut stts_body = Vec::new();
    stts_body.extend_from_slice(&0u32.to_be_bytes());
    stts_body.extend_from_slice(&(durations.len() as u32).to_be_bytes());
    for dur in &durations {
        stts_body.extend_from_slice(&1u32.to_be_bytes());
        stts_body.extend_from_slice(&dur.to_be_bytes());
    }
    let stts = mp4_box(b"stts", &stts_body);

    let mut stsc_body = Vec::new();
    stsc_body.extend_from_slice(&0u32.to_be_bytes());
    stsc_body.extend_from_slice(&1u32.to_be_bytes());
    stsc_body.extend_from_slice(&1u32.to_be_bytes());
    stsc_body.extend_from_slice(&(sample_sizes.len() as u32).to_be_bytes());
    stsc_body.extend_from_slice(&1u32.to_be_bytes());
    let stsc = mp4_box(b"stsc", &stsc_body);

    let mut stsz_body = Vec::new();
    stsz_body.extend_from_slice(&0u32.to_be_bytes());
    stsz_body.extend_from_slice(&0u32.to_be_bytes());
    stsz_body.extend_from_slice(&(sample_sizes.len() as u32).to_be_bytes());
    for sz in &sample_sizes {
        stsz_body.extend_from_slice(&sz.to_be_bytes());
    }
    let stsz = mp4_box(b"stsz", &stsz_body);

    let mut stco_body = Vec::new();
    stco_body.extend_from_slice(&0u32.to_be_bytes());
    stco_body.extend_from_slice(&1u32.to_be_bytes());
    stco_body.extend_from_slice(&mdat_data_offset.to_be_bytes());
    let stco = mp4_box(b"stco", &stco_body);

    let mut stbl_body = Vec::new();
    stbl_body.extend_from_slice(&stsd);
    stbl_body.extend_from_slice(&stts);
    stbl_body.extend_from_slice(&stsc);
    stbl_body.extend_from_slice(&stsz);
    stbl_body.extend_from_slice(&stco);
    let stbl = mp4_box(b"stbl", &stbl_body);
    let minf = mp4_box(b"minf", &stbl);

    let mut mdia_body = Vec::new();
    mdia_body.extend_from_slice(&mdhd);
    mdia_body.extend_from_slice(&hdlr);
    mdia_body.extend_from_slice(&minf);
    let mdia = mp4_box(b"mdia", &mdia_body);

    let mut trak_body = Vec::new();
    trak_body.extend_from_slice(&tkhd);
    trak_body.extend_from_slice(&mdia);
    let trak = mp4_box(b"trak", &trak_body);
    let moov = mp4_box(b"moov", &trak);

    let mut out = Vec::new();
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&mdat);
    out.extend_from_slice(&moov);
    out
}

pub fn build_oversized_stsz_tx3g_mp4(lang: &[u8; 3], declared_samples: u32) -> Vec<u8> {
    let mut ftyp_payload = Vec::new();
    ftyp_payload.extend_from_slice(b"isom");
    ftyp_payload.extend_from_slice(&0x200u32.to_be_bytes());
    ftyp_payload.extend_from_slice(b"isommp42");
    let ftyp = mp4_box(b"ftyp", &ftyp_payload);

    let mut tkhd_body = vec![0u8; 84];
    tkhd_body[12..16].copy_from_slice(&1u32.to_be_bytes());
    let tkhd = mp4_box(b"tkhd", &tkhd_body);

    let mut mdhd_body = vec![0u8; 24];
    mdhd_body[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mdhd_body[16..20].copy_from_slice(&1000u32.to_be_bytes());
    mdhd_body[20..22].copy_from_slice(&pack_iso_639_2(lang).to_be_bytes());
    let mdhd = mp4_box(b"mdhd", &mdhd_body);

    let mut hdlr_body = vec![0u8; 24];
    hdlr_body[8..12].copy_from_slice(b"sbtl");
    hdlr_body.extend_from_slice(b"Full Dialogue\0");
    let hdlr = mp4_box(b"hdlr", &hdlr_body);

    let mut stsd_body = Vec::new();
    stsd_body.extend_from_slice(&0u32.to_be_bytes());
    stsd_body.extend_from_slice(&1u32.to_be_bytes());
    stsd_body.extend_from_slice(&20u32.to_be_bytes());
    stsd_body.extend_from_slice(b"tx3g");
    stsd_body.extend_from_slice(&[0u8; 12]);
    let stsd = mp4_box(b"stsd", &stsd_body);

    let mut stsz_body = Vec::new();
    stsz_body.extend_from_slice(&0u32.to_be_bytes());
    stsz_body.extend_from_slice(&10u32.to_be_bytes());
    stsz_body.extend_from_slice(&declared_samples.to_be_bytes());
    let stsz = mp4_box(b"stsz", &stsz_body);

    let mut stbl_body = Vec::new();
    stbl_body.extend_from_slice(&stsd);
    stbl_body.extend_from_slice(&stsz);
    let stbl = mp4_box(b"stbl", &stbl_body);
    let minf = mp4_box(b"minf", &stbl);

    let mut mdia_body = Vec::new();
    mdia_body.extend_from_slice(&mdhd);
    mdia_body.extend_from_slice(&hdlr);
    mdia_body.extend_from_slice(&minf);
    let mdia = mp4_box(b"mdia", &mdia_body);

    let mut trak_body = Vec::new();
    trak_body.extend_from_slice(&tkhd);
    trak_body.extend_from_slice(&mdia);
    let trak = mp4_box(b"trak", &trak_body);
    let moov = mp4_box(b"moov", &trak);

    let mut out = Vec::new();
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    out
}

pub fn build_synthetic_speech_wav(
    sample_rate: u32,
    duration_ms: u32,
    speech_segments_ms: &[(u32, u32)],
) -> Vec<u8> {
    let num_samples = ((u64::from(sample_rate) * u64::from(duration_ms)) / 1000) as usize;
    let mut pcm = Vec::with_capacity(num_samples * 2);
    let freq = 440.0f32;

    for i in 0..num_samples {
        let t_ms = ((i as u64) * 1000 / u64::from(sample_rate)) as u32;
        let speaking = speech_segments_ms
            .iter()
            .any(|&(start, end)| t_ms >= start && t_ms < end);
        let sample = if speaking {
            let phase = 2.0 * std::f32::consts::PI * freq * (i as f32) / (sample_rate as f32);
            (phase.sin() * 20_000.0) as i16
        } else {
            0i16
        };
        pcm.extend_from_slice(&sample.to_le_bytes());
    }

    let data_len = pcm.len() as u32;
    let riff_len = 36 + data_len;
    let byte_rate = sample_rate * 2;
    let mut wav = Vec::with_capacity((44 + data_len) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm);
    wav
}
