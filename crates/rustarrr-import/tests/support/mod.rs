#![allow(dead_code)]

fn ebml_vint_size(len: usize) -> Vec<u8> {
    if len < 0x7f {
        vec![0x80 | (len as u8)]
    } else if len < 0x3fff {
        let val = 0x4000u16 | (len as u16);
        val.to_be_bytes().to_vec()
    } else if len < 0x001f_ffff {
        let val = 0x0020_0000u32 | (len as u32);
        val.to_be_bytes()[1..].to_vec()
    } else {
        let val = 0x1000_0000u32 | (len as u32);
        val.to_be_bytes().to_vec()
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
    let first_nonzero = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    ebml_elem(id, &bytes[first_nonzero..])
}

fn ebml_f64(id: &[u8], val: f64) -> Vec<u8> {
    ebml_elem(id, &val.to_be_bytes())
}

fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = parts.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

#[derive(Clone, Copy)]
pub enum SyntheticHdr {
    Sdr,
    Hdr10,
    Hlg,
    DolbyVisionProfile8,
}

pub fn build_synthetic_mkv(
    codec_id: &str,
    width: u64,
    height: u64,
    duration_ms: f64,
    hdr: SyntheticHdr,
    extra_padding_bytes: usize,
) -> Vec<u8> {
    let ebml_header = ebml_elem(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &concat(&[
            ebml_uint(&[0x42, 0x86], 1),
            ebml_uint(&[0x42, 0xF7], 1),
            ebml_uint(&[0x42, 0xF2], 4),
            ebml_uint(&[0x42, 0xF3], 8),
            ebml_elem(&[0x42, 0x82], b"matroska"),
            ebml_uint(&[0x42, 0x87], 4),
            ebml_uint(&[0x42, 0x85], 2),
        ]),
    );

    let info = ebml_elem(
        &[0x15, 0x49, 0xA9, 0x66],
        &concat(&[
            ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000),
            ebml_f64(&[0x44, 0x89], duration_ms),
        ]),
    );

    let mut video_children = vec![ebml_uint(&[0xB0], width), ebml_uint(&[0xBA], height)];

    match hdr {
        SyntheticHdr::Sdr => {}
        SyntheticHdr::Hdr10 | SyntheticHdr::DolbyVisionProfile8 => {
            let colour = ebml_elem(
                &[0x55, 0xB0],
                &concat(&[
                    ebml_uint(&[0x55, 0xB1], 9),
                    ebml_uint(&[0x55, 0xB2], 10),
                    ebml_uint(&[0x55, 0xBA], 16),
                    ebml_uint(&[0x55, 0xBB], 9),
                ]),
            );
            video_children.push(colour);
        }
        SyntheticHdr::Hlg => {
            let colour = ebml_elem(
                &[0x55, 0xB0],
                &concat(&[
                    ebml_uint(&[0x55, 0xB1], 9),
                    ebml_uint(&[0x55, 0xB2], 10),
                    ebml_uint(&[0x55, 0xBA], 18),
                    ebml_uint(&[0x55, 0xBB], 9),
                ]),
            );
            video_children.push(colour);
        }
    }

    let mut video_track_children = vec![
        ebml_uint(&[0xD7], 1),
        ebml_uint(&[0x73, 0xC5], 101),
        ebml_uint(&[0x83], 1),
        ebml_uint(&[0x88], 1),
        ebml_elem(&[0x86], codec_id.as_bytes()),
        ebml_elem(&[0xE0], &concat(&video_children)),
    ];

    if matches!(hdr, SyntheticHdr::DolbyVisionProfile8) {
        let mut dovi_record = [0u8; 24];
        dovi_record[0] = 1;
        dovi_record[1] = 0;
        let profile_level_flags: u16 = (8 << 9) | (6 << 3) | 0b101;
        dovi_record[2..4].copy_from_slice(&profile_level_flags.to_be_bytes());
        dovi_record[4] = 1 << 4;
        let mapping = ebml_elem(
            &[0x41, 0xE4],
            &concat(&[
                ebml_uint(&[0x41, 0xE7], u32::from_be_bytes(*b"dvvC") as u64),
                ebml_elem(&[0x41, 0xED], &dovi_record),
            ]),
        );
        video_track_children.push(mapping);
    }

    let video_track = ebml_elem(&[0xAE], &concat(&video_track_children));

    let audio_track_eng = ebml_elem(
        &[0xAE],
        &concat(&[
            ebml_uint(&[0xD7], 2),
            ebml_uint(&[0x73, 0xC5], 201),
            ebml_uint(&[0x83], 2),
            ebml_uint(&[0x88], 1),
            ebml_elem(&[0x22, 0xB5, 0x9C], b"eng"),
            ebml_elem(&[0x53, 0x6E], b"English 5.1"),
            ebml_elem(&[0x86], b"A_EAC3"),
            ebml_elem(
                &[0xE1],
                &concat(&[ebml_f64(&[0xB5], 48_000.0), ebml_uint(&[0x9F], 6)]),
            ),
        ]),
    );

    let audio_track_jpn = ebml_elem(
        &[0xAE],
        &concat(&[
            ebml_uint(&[0xD7], 3),
            ebml_uint(&[0x73, 0xC5], 202),
            ebml_uint(&[0x83], 2),
            ebml_uint(&[0x88], 0),
            ebml_elem(&[0x22, 0xB5, 0x9C], b"jpn"),
            ebml_elem(&[0x53, 0x6E], b"Japanese Stereo"),
            ebml_elem(&[0x86], b"A_FLAC"),
            ebml_elem(
                &[0xE1],
                &concat(&[ebml_f64(&[0xB5], 48_000.0), ebml_uint(&[0x9F], 2)]),
            ),
        ]),
    );

    let sub_track_eng_default = ebml_elem(
        &[0xAE],
        &concat(&[
            ebml_uint(&[0xD7], 4),
            ebml_uint(&[0x73, 0xC5], 301),
            ebml_uint(&[0x83], 17),
            ebml_uint(&[0x88], 1),
            ebml_uint(&[0x55, 0xAA], 0),
            ebml_elem(&[0x22, 0xB5, 0x9C], b"eng"),
            ebml_elem(&[0x53, 0x6E], b"English Full"),
            ebml_elem(&[0x86], b"S_TEXT/UTF8"),
        ]),
    );

    let sub_track_tha_forced = ebml_elem(
        &[0xAE],
        &concat(&[
            ebml_uint(&[0xD7], 5),
            ebml_uint(&[0x73, 0xC5], 302),
            ebml_uint(&[0x83], 17),
            ebml_uint(&[0x88], 0),
            ebml_uint(&[0x55, 0xAA], 1),
            ebml_elem(&[0x22, 0xB5, 0x9C], b"tha"),
            ebml_elem(&[0x53, 0x6E], b"Thai Signs"),
            ebml_elem(&[0x86], b"S_TEXT/ASS"),
        ]),
    );

    let sub_track_commentary = ebml_elem(
        &[0xAE],
        &concat(&[
            ebml_uint(&[0xD7], 6),
            ebml_uint(&[0x73, 0xC5], 303),
            ebml_uint(&[0x83], 17),
            ebml_uint(&[0x88], 0),
            ebml_uint(&[0x55, 0xAA], 0),
            ebml_uint(&[0x55, 0xBC], 1),
            ebml_elem(&[0x22, 0xB5, 0x9C], b"eng"),
            ebml_elem(&[0x53, 0x6E], b"Director's Commentary"),
            ebml_elem(&[0x86], b"S_TEXT/UTF8"),
        ]),
    );

    let tracks = ebml_elem(
        &[0x16, 0x54, 0xAE, 0x6B],
        &concat(&[
            video_track,
            audio_track_eng,
            audio_track_jpn,
            sub_track_eng_default,
            sub_track_tha_forced,
            sub_track_commentary,
        ]),
    );

    let mut segment_parts = vec![info, tracks];
    if extra_padding_bytes > 0 {
        segment_parts.push(ebml_elem(&[0xEC], &vec![0u8; extra_padding_bytes]));
    }
    let segment = ebml_elem(&[0x18, 0x53, 0x80, 0x67], &concat(&segment_parts));

    concat(&[ebml_header, segment])
}

fn mp4_box(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let len = (8 + body.len()) as u32;
    let mut out = Vec::with_capacity(len as usize);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

fn mp4_fullbox(fourcc: &[u8; 4], version: u8, flags: [u8; 3], body: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(4 + body.len());
    full.push(version);
    full.extend_from_slice(&flags);
    full.extend_from_slice(body);
    mp4_box(fourcc, &full)
}

fn pack_iso639(code: &[u8; 3]) -> [u8; 2] {
    let c0 = u16::from(code[0].saturating_sub(0x60)) & 0x1f;
    let c1 = u16::from(code[1].saturating_sub(0x60)) & 0x1f;
    let c2 = u16::from(code[2].saturating_sub(0x60)) & 0x1f;
    ((c0 << 10) | (c1 << 5) | c2).to_be_bytes()
}

fn identity_matrix() -> [u8; 36] {
    let mut m = [0u8; 36];
    m[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    m[16..20].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    m[32..36].copy_from_slice(&0x4000_0000u32.to_be_bytes());
    m
}

pub fn build_synthetic_mp4(
    video_fourcc: &[u8; 4],
    width: u16,
    height: u16,
    duration_secs: u32,
    include_dolby_vision: bool,
) -> Vec<u8> {
    let ftyp = mp4_box(b"ftyp", b"isom\x00\x00\x02\x00isomiso2mp41");

    let duration_ms = duration_secs * 1000;
    let mut mvhd_body = Vec::new();
    mvhd_body.extend_from_slice(&0u32.to_be_bytes());
    mvhd_body.extend_from_slice(&0u32.to_be_bytes());
    mvhd_body.extend_from_slice(&1000u32.to_be_bytes());
    mvhd_body.extend_from_slice(&duration_ms.to_be_bytes());
    mvhd_body.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    mvhd_body.extend_from_slice(&0x0100u16.to_be_bytes());
    mvhd_body.extend_from_slice(&[0u8; 10]);
    mvhd_body.extend_from_slice(&identity_matrix());
    mvhd_body.extend_from_slice(&[0u8; 24]);
    mvhd_body.extend_from_slice(&4u32.to_be_bytes());
    let mvhd = mp4_fullbox(b"mvhd", 0, [0, 0, 0], &mvhd_body);

    let make_tkhd = |track_id: u32, w: u16, h: u16| -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&track_id.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&duration_ms.to_be_bytes());
        b.extend_from_slice(&[0u8; 8]);
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&identity_matrix());
        b.extend_from_slice(&(u32::from(w) << 16).to_be_bytes());
        b.extend_from_slice(&(u32::from(h) << 16).to_be_bytes());
        mp4_fullbox(b"tkhd", 0, [0, 0, 3], &b)
    };

    let make_mdhd = |lang: &[u8; 3]| -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&1000u32.to_be_bytes());
        b.extend_from_slice(&duration_ms.to_be_bytes());
        b.extend_from_slice(&pack_iso639(lang));
        b.extend_from_slice(&0u16.to_be_bytes());
        mp4_fullbox(b"mdhd", 0, [0, 0, 0], &b)
    };

    let make_hdlr = |handler: &[u8; 4], name: &[u8]| -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(handler);
        b.extend_from_slice(&[0u8; 12]);
        b.extend_from_slice(name);
        b.push(0);
        mp4_fullbox(b"hdlr", 0, [0, 0, 0], &b)
    };

    let mut visual_entry = Vec::new();
    visual_entry.extend_from_slice(&[0u8; 6]);
    visual_entry.extend_from_slice(&1u16.to_be_bytes());
    visual_entry.extend_from_slice(&[0u8; 16]);
    visual_entry.extend_from_slice(&width.to_be_bytes());
    visual_entry.extend_from_slice(&height.to_be_bytes());
    visual_entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    visual_entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    visual_entry.extend_from_slice(&0u32.to_be_bytes());
    visual_entry.extend_from_slice(&1u16.to_be_bytes());
    visual_entry.extend_from_slice(&[0u8; 32]);
    visual_entry.extend_from_slice(&0x0018u16.to_be_bytes());
    visual_entry.extend_from_slice(&(-1i16).to_be_bytes());

    if include_dolby_vision {
        let mut colr_body = Vec::new();
        colr_body.extend_from_slice(b"nclx");
        colr_body.extend_from_slice(&9u16.to_be_bytes());
        colr_body.extend_from_slice(&16u16.to_be_bytes());
        colr_body.extend_from_slice(&9u16.to_be_bytes());
        colr_body.push(0);
        visual_entry.extend_from_slice(&mp4_box(b"colr", &colr_body));

        let mut dovi = [0u8; 24];
        dovi[0] = 1;
        dovi[1] = 0;
        let profile_level_flags: u16 = (8 << 9) | (6 << 3) | 0b101;
        dovi[2..4].copy_from_slice(&profile_level_flags.to_be_bytes());
        dovi[4] = 1 << 4;
        visual_entry.extend_from_slice(&mp4_box(b"dvvC", &dovi));
    }

    let video_stsd = mp4_fullbox(
        b"stsd",
        0,
        [0, 0, 0],
        &concat(&[
            1u32.to_be_bytes().to_vec(),
            mp4_box(video_fourcc, &visual_entry),
        ]),
    );
    let video_trak = mp4_box(
        b"trak",
        &concat(&[
            make_tkhd(1, width, height),
            mp4_box(
                b"mdia",
                &concat(&[
                    make_mdhd(b"eng"),
                    make_hdlr(b"vide", b"VideoHandler"),
                    mp4_box(b"minf", &mp4_box(b"stbl", &video_stsd)),
                ]),
            ),
        ]),
    );

    let mut audio_entry = Vec::new();
    audio_entry.extend_from_slice(&[0u8; 6]);
    audio_entry.extend_from_slice(&1u16.to_be_bytes());
    audio_entry.extend_from_slice(&[0u8; 8]);
    audio_entry.extend_from_slice(&2u16.to_be_bytes());
    audio_entry.extend_from_slice(&16u16.to_be_bytes());
    audio_entry.extend_from_slice(&0u16.to_be_bytes());
    audio_entry.extend_from_slice(&0u16.to_be_bytes());
    audio_entry.extend_from_slice(&(48_000u32 << 16).to_be_bytes());
    let esds_body: [u8; 27] = [
        0x03, 0x19, 0x00, 0x02, 0x00, 0x04, 0x11, 0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01, 0xf4,
        0x00, 0x00, 0x01, 0xf4, 0x00, 0x05, 0x02, 0x11, 0x90, 0x06, 0x01, 0x02,
    ];
    audio_entry.extend_from_slice(&mp4_fullbox(b"esds", 0, [0, 0, 0], &esds_body));
    let audio_stsd = mp4_fullbox(
        b"stsd",
        0,
        [0, 0, 0],
        &concat(&[1u32.to_be_bytes().to_vec(), mp4_box(b"mp4a", &audio_entry)]),
    );
    let audio_trak = mp4_box(
        b"trak",
        &concat(&[
            make_tkhd(2, 0, 0),
            mp4_box(
                b"mdia",
                &concat(&[
                    make_mdhd(b"eng"),
                    make_hdlr(b"soun", b"SoundHandler"),
                    mp4_box(b"minf", &mp4_box(b"stbl", &audio_stsd)),
                ]),
            ),
        ]),
    );

    let mut sub_entry = Vec::new();
    sub_entry.extend_from_slice(&[0u8; 6]);
    sub_entry.extend_from_slice(&1u16.to_be_bytes());
    let sub_stsd = mp4_fullbox(
        b"stsd",
        0,
        [0, 0, 0],
        &concat(&[1u32.to_be_bytes().to_vec(), mp4_box(b"tx3g", &sub_entry)]),
    );
    let sub_trak = mp4_box(
        b"trak",
        &concat(&[
            make_tkhd(3, 0, 0),
            mp4_box(
                b"mdia",
                &concat(&[
                    make_mdhd(b"tha"),
                    make_hdlr(b"sbtl", b"Thai Subtitles"),
                    mp4_box(b"minf", &mp4_box(b"stbl", &sub_stsd)),
                ]),
            ),
        ]),
    );

    let moov = mp4_box(b"moov", &concat(&[mvhd, video_trak, audio_trak, sub_trak]));
    concat(&[ftyp, moov])
}

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Redirect;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use rustarrr_import::{JellyfinClient, JellyfinConfig};
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[derive(Default)]
pub struct MockJellyfinState {
    pub expected_token: String,
    pub full_scan_hits: usize,
    pub media_updates: Vec<(String, String)>,
    pub items_by_path: HashMap<String, String>,
    pub deleted_items: Vec<String>,
    pub redirect_to: Option<String>,
}

async fn handle_full_refresh(State(state): State<Arc<Mutex<MockJellyfinState>>>) -> StatusCode {
    state.lock().unwrap().full_scan_hits += 1;
    StatusCode::NO_CONTENT
}

async fn handle_media_updated(
    State(state): State<Arc<Mutex<MockJellyfinState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<StatusCode, Redirect> {
    let mut guard = state.lock().unwrap();
    if let Some(target) = guard.redirect_to.clone() {
        return Err(Redirect::temporary(&target));
    }
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != guard.expected_token {
        return Ok(StatusCode::UNAUTHORIZED);
    }
    if let Some(updates) = body.get("Updates").and_then(Value::as_array) {
        for entry in updates {
            let path = entry
                .get("Path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let kind = entry
                .get("UpdateType")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            guard.media_updates.push((path, kind));
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn handle_items_query(
    State(state): State<Arc<Mutex<MockJellyfinState>>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let guard = state.lock().unwrap();
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != guard.expected_token {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    let requested_path = params.get("Path").cloned().unwrap_or_default();
    let mut items = Vec::new();
    if let Some(id) = guard.items_by_path.get(&requested_path) {
        items.push(json!({
            "Id": id,
            "Path": requested_path,
        }));
    }
    items.push(json!({
        "Id": "unrelated-item",
        "Path": "/library/Other/Other.mkv",
    }));
    (StatusCode::OK, Json(json!({ "Items": items })))
}

async fn handle_delete_item(
    State(state): State<Arc<Mutex<MockJellyfinState>>>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> StatusCode {
    let mut guard = state.lock().unwrap();
    let token = headers
        .get("x-emby-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token != guard.expected_token {
        return StatusCode::UNAUTHORIZED;
    }
    let existed = guard.items_by_path.values().any(|id| id == &item_id);
    if existed {
        guard.items_by_path.retain(|_, v| v != &item_id);
        guard.deleted_items.push(item_id);
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

pub async fn spawn_router(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    format!("http://{addr}")
}

pub fn mock_jellyfin_router(state: Arc<Mutex<MockJellyfinState>>) -> Router {
    Router::new()
        .route("/Library/Refresh", post(handle_full_refresh))
        .route("/Library/Media/Updated", post(handle_media_updated))
        .route("/Items", get(handle_items_query))
        .route("/Items/{item_id}", delete(handle_delete_item))
        .with_state(state)
}

pub async fn spawn_mock_jellyfin(
    state: Arc<Mutex<MockJellyfinState>>,
    token: &str,
) -> Arc<JellyfinClient> {
    let base_url = spawn_router(mock_jellyfin_router(state)).await;
    Arc::new(JellyfinClient::new(JellyfinConfig::new(base_url, token)).expect("jellyfin client"))
}
