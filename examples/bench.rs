//! Medição de velocidade do núcleo (frame gzip → eventos).
//! Uso: `cargo run --release --example bench`

use std::io::Write;
use std::time::Instant;

use bytes::Bytes;
use faisca::proto::*;
use faisca::{frame, Decoder, DecoderConfig, GiftTrackerConfig};
use prost::Message;

fn main() {
    // Lote realista: 40 mensagens (presentes em combo, chat, curtidas, entradas).
    let mut msgs = Vec::new();
    for i in 0..40i64 {
        let common = Some(CommonMessageData {
            msg_id: i + 1,
            room_id: 1,
            create_time: 1,
            ..Default::default()
        });
        let user = Some(User {
            id: 1000 + i % 7,
            display_id: format!("usuario_{i}"),
            nickname: "Fulano de Tal ⚡".into(),
            avatar_thumb: Some(ImageModel {
                url_list: vec!["https://p16-sign.tiktokcdn.com/avatar.webp".into()],
            }),
            ..Default::default()
        });
        let (method, payload) = match i % 4 {
            0 => (
                "WebcastGiftMessage",
                GiftMessage {
                    common,
                    user,
                    gift_id: 5655,
                    repeat_count: (i / 4 + 1) as i32,
                    group_id: 7,
                    gift: Some(Gift {
                        id: 5655,
                        name: "Rose".into(),
                        diamond_count: 1,
                        r#type: 1,
                        ..Default::default()
                    }),
                    ..Default::default()
                }
                .encode_to_vec(),
            ),
            1 => (
                "WebcastChatMessage",
                ChatMessage {
                    common,
                    user,
                    content: "que live boa!!".into(),
                    ..Default::default()
                }
                .encode_to_vec(),
            ),
            2 => (
                "WebcastLikeMessage",
                LikeMessage {
                    common,
                    user,
                    count: 15,
                    total: 99999,
                }
                .encode_to_vec(),
            ),
            _ => (
                "WebcastMemberMessage",
                MemberMessage {
                    common,
                    user,
                    member_count: 500,
                    action: 1,
                }
                .encode_to_vec(),
            ),
        };
        msgs.push(BaseProtoMessage {
            method: method.into(),
            payload: payload.into(),
            msg_id: i + 1,
            ..Default::default()
        });
    }
    let result = ProtoMessageFetchResult {
        messages: msgs,
        cursor: "x".into(),
        ..Default::default()
    };
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&result.encode_to_vec()).unwrap();
    let frame_bytes = Bytes::from(
        WebcastPushFrame {
            payload_encoding: "pb".into(),
            payload_type: "msg".into(),
            payload: gz.finish().unwrap().into(),
            ..Default::default()
        }
        .encode_to_vec(),
    );

    let iters = 50_000;
    let mut out = Vec::with_capacity(64);
    let mut total_events = 0usize;
    let t = Instant::now();
    for _ in 0..iters {
        // Decoder novo a cada volta para os IDs não virarem "duplicata".
        let mut d = Decoder::new(DecoderConfig {
            gifts: GiftTrackerConfig::default(),
            ..Default::default()
        });
        if let frame::Frame::Messages { result, .. } =
            frame::decode_frame(frame_bytes.clone()).unwrap()
        {
            d.process(&result, Instant::now(), &mut out);
        }
        total_events += out.len();
        out.clear();
    }
    let el = t.elapsed();
    let per_frame = el / iters;
    println!("frames: {iters}  eventos: {total_events}");
    println!("{:?} por frame (gzip + protobuf + eventos)", per_frame);
    println!(
        "{:.0} eventos/segundo num núcleo",
        total_events as f64 / el.as_secs_f64()
    );
}
