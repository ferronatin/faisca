//! Testes de ponta a ponta do núcleo: frame binário → eventos.

use std::io::Write;
use std::time::Instant;

use bytes::Bytes;
use faisca::frame::{self, Frame};
use faisca::proto::*;
use faisca::{Decoder, DecoderConfig, Event, EventFilter, GiftPhase};
use prost::Message;

fn common(msg_id: i64) -> Option<CommonMessageData> {
    Some(CommonMessageData {
        msg_id,
        room_id: 42,
        create_time: 1_700_000_000_000,
        ..Default::default()
    })
}

fn usr(id: i64, at: &str) -> Option<User> {
    Some(User {
        id,
        display_id: at.into(),
        nickname: at.to_uppercase(),
        ..Default::default()
    })
}

fn gift_msg(msg_id: i64, user: i64, count: i32, end: bool, group: i64) -> BaseProtoMessage {
    let g = GiftMessage {
        common: common(msg_id),
        gift_id: 5655,
        repeat_count: count,
        repeat_end: end as i32,
        group_id: group,
        user: usr(user, "fulano"),
        gift: Some(Gift {
            id: 5655,
            name: "Rose".into(),
            diamond_count: 1,
            r#type: 1,
            ..Default::default()
        }),
        ..Default::default()
    };
    base("WebcastGiftMessage", msg_id, g.encode_to_vec())
}

fn base(method: &str, msg_id: i64, payload: Vec<u8>) -> BaseProtoMessage {
    BaseProtoMessage {
        method: method.into(),
        payload: Bytes::from(payload),
        msg_id,
        ..Default::default()
    }
}

fn batch(messages: Vec<BaseProtoMessage>) -> ProtoMessageFetchResult {
    ProtoMessageFetchResult {
        messages,
        cursor: "c1".into(),
        internal_ext: "ext".into(),
        need_ack: true,
        ..Default::default()
    }
}

fn push_frame(result: &ProtoMessageFetchResult, gzip: bool) -> Bytes {
    let mut payload = result.encode_to_vec();
    if gzip {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(&payload).unwrap();
        payload = e.finish().unwrap();
    }
    let f = WebcastPushFrame {
        log_id: 777,
        payload_encoding: "pb".into(),
        payload_type: "msg".into(),
        payload: Bytes::from(payload),
        ..Default::default()
    };
    Bytes::from(f.encode_to_vec())
}

#[test]
fn frame_com_e_sem_gzip() {
    let b = batch(vec![gift_msg(1, 10, 1, true, 0)]);
    for gz in [false, true] {
        match frame::decode_frame(push_frame(&b, gz)).unwrap() {
            Frame::Messages { log_id, result } => {
                assert_eq!(log_id, 777);
                assert_eq!(result, b);
            }
            other => panic!("esperava mensagens, veio {other:?}"),
        }
    }
}

#[test]
fn frames_de_saida_sao_validos() {
    let hb = WebcastPushFrame::decode(&frame::heartbeat(42, 3)[..]).unwrap();
    assert_eq!(hb.payload_type, "hb");
    assert_eq!(
        HeartBeatMessage::decode(hb.payload).unwrap(),
        HeartBeatMessage {
            room_id: 42,
            send_packet_seq_id: 3
        }
    );

    let er = WebcastPushFrame::decode(&frame::enter_room(42, 99)[..]).unwrap();
    assert_eq!(er.payload_type, "im_enter_room");
    let m = ImEnterRoomMessage::decode(er.payload).unwrap();
    // O site manda só room_id, live_id e identity (o enter_unique_id não vai).
    assert_eq!(
        (m.room_id, m.enter_unique_id, m.live_id, m.identity.as_str()),
        (42, 0, 12, "audience")
    );

    let ack = WebcastPushFrame::decode(&frame::ack(5, "abc")[..]).unwrap();
    assert_eq!(
        (ack.log_id, ack.payload_type.as_str(), &ack.payload[..]),
        (5, "ack", &b"abc"[..])
    );
}

#[test]
fn todos_os_tipos_de_evento() {
    let chat = ChatMessage {
        common: common(2),
        user: usr(1, "ana"),
        content: "oi!".into(),
        ..Default::default()
    };
    let like = LikeMessage {
        common: common(3),
        count: 15,
        total: 1000,
        user: usr(2, "bia"),
    };
    let join = MemberMessage {
        common: common(4),
        user: usr(3, "caio"),
        member_count: 50,
        action: 1,
    };
    let follow = SocialMessage {
        common: Some(CommonMessageData {
            msg_id: 5,
            display_text: Some(Text {
                key: "pm_mt_guidance_viewer_follow".into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        user: usr(4, "dani"),
        ..Default::default()
    };
    let share = SocialMessage {
        common: Some(CommonMessageData {
            msg_id: 6,
            display_text: Some(Text {
                key: "pm_mt_guidance_share".into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        user: usr(5, "edu"),
        ..Default::default()
    };
    let viewers = RoomUserSeqMessage {
        common: common(7),
        total: 321,
        total_user: 5000,
    };
    let end = ControlMessage {
        common: common(8),
        action: control_action::STREAM_ENDED,
        tips: String::new(),
    };

    let b = batch(vec![
        base("WebcastChatMessage", 2, chat.encode_to_vec()),
        base("WebcastLikeMessage", 3, like.encode_to_vec()),
        base("WebcastMemberMessage", 4, join.encode_to_vec()),
        base("WebcastSocialMessage", 5, follow.encode_to_vec()),
        base("WebcastSocialMessage", 6, share.encode_to_vec()),
        base("WebcastRoomUserSeqMessage", 7, viewers.encode_to_vec()),
        base("WebcastControlMessage", 8, end.encode_to_vec()),
        base("WebcastAlgoQualquer", 9, vec![1, 2, 3]),
    ]);
    let mut d = Decoder::default();
    let mut out = vec![];
    d.process(&b, Instant::now(), &mut out);
    assert_eq!(out.len(), 7, "{out:#?}");
    assert!(
        matches!(&out[0], Event::Chat(c) if c.comment == "oi!" && c.user.unique_id == "ana" && c.meta.room_id == 42)
    );
    assert!(matches!(&out[1], Event::Like(l) if l.count == 15 && l.total_likes == 1000));
    assert!(
        matches!(&out[2], Event::Join(j) if j.user.unique_id == "caio" && j.viewer_count == 50)
    );
    assert!(matches!(&out[3], Event::Follow(f) if f.user.unique_id == "dani"));
    assert!(matches!(&out[4], Event::Share(s) if s.user.unique_id == "edu"));
    assert!(
        matches!(&out[5], Event::ViewerCount(v) if v.viewers == 321 && v.total_viewers == 5000)
    );
    assert!(matches!(&out[6], Event::StreamEnd(_)));
}

#[test]
fn duplicatas_entre_lotes_sao_descartadas() {
    let mut d = Decoder::default();
    let mut out = vec![];
    let t = Instant::now();
    d.process(
        &batch(vec![
            gift_msg(100, 1, 1, false, 9),
            gift_msg(101, 1, 2, false, 9),
        ]),
        t,
        &mut out,
    );
    // Reconexão: o servidor reenviou as mesmas mensagens e mais uma.
    d.process(
        &batch(vec![
            gift_msg(100, 1, 1, false, 9),
            gift_msg(101, 1, 2, false, 9),
            gift_msg(102, 1, 3, true, 9),
        ]),
        t,
        &mut out,
    );
    let sum: u32 = out
        .iter()
        .map(|e| if let Event::Gift(g) = e { g.delta } else { 0 })
        .sum();
    assert_eq!(sum, 3);
    assert_eq!(d.stats().duplicates, 2);
    assert!(
        matches!(out.last(), Some(Event::Gift(g)) if g.phase == GiftPhase::ComboEnd && g.total == 3)
    );
}

#[test]
fn historico_e_ignorado_por_padrao() {
    let mut m = gift_msg(1, 1, 50, true, 0);
    m.is_history = true;
    let b = batch(vec![m]);
    let mut out = vec![];
    Decoder::default().process(&b, Instant::now(), &mut out);
    assert!(
        out.is_empty(),
        "presente antigo não pode disparar ação no jogo"
    );

    let mut d = Decoder::new(DecoderConfig {
        emit_history: true,
        ..Default::default()
    });
    d.process(&b, Instant::now(), &mut out);
    assert!(matches!(&out[0], Event::Gift(g) if g.meta.is_history));
}

#[test]
fn historico_ignorado_nao_volta_como_ao_vivo() {
    let mut d = Decoder::default();
    let mut out = vec![];
    let mut h = gift_msg(1, 1, 5, true, 0);
    h.is_history = true;
    d.process(&batch(vec![h]), Instant::now(), &mut out);
    d.process(
        &batch(vec![gift_msg(1, 1, 5, true, 0)]),
        Instant::now(),
        &mut out,
    );
    assert!(out.is_empty());
}

#[test]
fn filtro_desliga_decodificacao() {
    let chat = ChatMessage {
        common: common(2),
        user: usr(1, "ana"),
        content: "oi".into(),
        ..Default::default()
    };
    let b = batch(vec![
        base("WebcastChatMessage", 2, chat.encode_to_vec()),
        gift_msg(3, 1, 1, true, 0),
    ]);
    let mut d = Decoder::new(DecoderConfig {
        filter: EventFilter {
            chat: false,
            ..EventFilter::ALL
        },
        ..Default::default()
    });
    let mut out = vec![];
    d.process(&b, Instant::now(), &mut out);
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0], Event::Gift(_)));
}

#[test]
fn raw_para_mensagens_desconhecidas() {
    let b = batch(vec![base("WebcastNovidade", 1, vec![8, 1])]);
    let mut d = Decoder::new(DecoderConfig {
        emit_raw: true,
        ..Default::default()
    });
    let mut out = vec![];
    d.process(&b, Instant::now(), &mut out);
    assert!(
        matches!(&out[0], Event::Raw { method, payload } if method == "WebcastNovidade" && payload[..] == [8, 1])
    );
}

#[test]
fn mensagem_corrompida_nao_derruba_o_lote() {
    let b = batch(vec![
        base("WebcastChatMessage", 1, vec![0xff, 0xff, 0xff, 0xff]),
        gift_msg(2, 1, 1, true, 0),
    ]);
    let mut d = Decoder::default();
    let mut out = vec![];
    d.process(&b, Instant::now(), &mut out);
    assert_eq!(out.len(), 1);
    assert_eq!(d.stats().decode_errors, 1);
}

/// Bytes aleatórios nunca podem causar pânico, só erro.
#[test]
fn bytes_aleatorios_nunca_dao_panico() {
    let mut s: u64 = 12345;
    let mut d = Decoder::default();
    let mut out = vec![];
    for len in 0..3000usize {
        let mut v = Vec::with_capacity(len % 600);
        for _ in 0..(len % 600) {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            v.push(s as u8);
        }
        if len % 3 == 0 && v.len() > 3 {
            v[0] = 0x1f;
            v[1] = 0x8b;
            v[2] = 0x08; // finge ser gzip
        }
        let _ = frame::decode_frame(Bytes::from(v.clone()));
        for method in [
            "WebcastGiftMessage",
            "WebcastChatMessage",
            "WebcastSocialMessage",
            "WebcastControlMessage",
        ] {
            d.process_message(&base(method, 0, v.clone()), Instant::now(), &mut out);
        }
    }
}

#[test]
fn gzip_bomba_e_recusado() {
    let zeros = vec![0u8; frame::MAX_DECOMPRESSED + 1024];
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    e.write_all(&zeros).unwrap();
    let gz = e.finish().unwrap();
    assert!(matches!(
        frame::maybe_gunzip(Bytes::from(gz)),
        Err(faisca::Error::TooLarge(_))
    ));
}
