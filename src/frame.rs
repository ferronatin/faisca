//! Frames binários do WebSocket: leitura (com gzip) e montagem
//! de heartbeat, entrada na sala e ACK.

use std::io::Read;

use bytes::Bytes;
use prost::Message;

use crate::error::{Error, Result};
use crate::proto::{
    HeartBeatMessage, ImEnterRoomMessage, ProtoMessageFetchResult, WebcastPushFrame,
};

/// Limite de segurança para payload descompactado (protege contra "gzip bomb").
pub const MAX_DECOMPRESSED: usize = 32 * 1024 * 1024;

/// Um frame já interpretado.
#[derive(Debug)]
pub enum Frame {
    /// Lote de mensagens. Se `need_ack`, responda com [`ack`].
    Messages {
        log_id: i64,
        result: ProtoMessageFetchResult,
    },
    /// Resposta à entrada na sala.
    EnterRoomResponse,
    /// Outro tipo (`hb`, etc.). Pode ser ignorado.
    Other { payload_type: String },
}

fn is_gzip(b: &[u8]) -> bool {
    b.len() > 2 && b[0] == 0x1f && b[1] == 0x8b && b[2] == 0x08
}

/// Descompacta se for gzip; senão devolve os mesmos bytes (sem cópia).
pub fn maybe_gunzip(payload: Bytes) -> Result<Bytes> {
    if !is_gzip(&payload) {
        return Ok(payload);
    }
    let mut out = Vec::with_capacity(payload.len() * 4);
    let mut dec = flate2::read::MultiGzDecoder::new(&payload[..]).take(MAX_DECOMPRESSED as u64 + 1);
    dec.read_to_end(&mut out).map_err(Error::Gzip)?;
    if out.len() > MAX_DECOMPRESSED {
        return Err(Error::TooLarge(MAX_DECOMPRESSED));
    }
    Ok(Bytes::from(out))
}

/// Interpreta um frame binário recebido do WebSocket.
pub fn decode_frame(data: Bytes) -> Result<Frame> {
    let frame = WebcastPushFrame::decode(data)?;
    match frame.payload_type.as_str() {
        "im_enter_room_resp" => Ok(Frame::EnterRoomResponse),
        "msg" | "" if frame.payload_encoding == "pb" || frame.payload_encoding.is_empty() => {
            let payload = maybe_gunzip(frame.payload)?;
            let result = ProtoMessageFetchResult::decode(payload)?;
            Ok(Frame::Messages {
                log_id: frame.log_id,
                result,
            })
        }
        _ => Ok(Frame::Other {
            payload_type: frame.payload_type,
        }),
    }
}

/// Interpreta a resposta HTTP inicial (o mesmo `ProtoMessageFetchResult`, talvez em gzip).
pub fn decode_fetch_result(data: Bytes) -> Result<ProtoMessageFetchResult> {
    Ok(ProtoMessageFetchResult::decode(maybe_gunzip(data)?)?)
}

fn wrap(payload_type: &str, payload: Vec<u8>, log_id: i64) -> Vec<u8> {
    WebcastPushFrame {
        log_id,
        payload_encoding: "pb".into(),
        payload_type: payload_type.into(),
        payload: Bytes::from(payload),
        ..Default::default()
    }
    .encode_to_vec()
}

/// Frame de heartbeat (manter a conexão viva).
pub fn heartbeat(room_id: i64, seq: i64) -> Vec<u8> {
    let hb = HeartBeatMessage {
        room_id,
        send_packet_seq_id: seq,
    }
    .encode_to_vec();
    wrap("hb", hb, 0)
}

/// Frame para entrar na sala.
///
/// O site envia só `room_id` (1), `live_id` (4) e `identity` (5); campos
/// extras como `enter_unique_id` e `filter_welcome_msg` fazem o servidor
/// devolver o frame sem entrar de fato na sala.
pub fn enter_room(room_id: i64, _enter_unique_id: i64) -> Vec<u8> {
    let msg = ImEnterRoomMessage {
        room_id,
        live_id: 12,
        identity: "audience".into(),
        ..Default::default()
    }
    .encode_to_vec();
    wrap("im_enter_room", msg, 0)
}

/// Frame de confirmação de recebimento.
pub fn ack(log_id: i64, internal_ext: &str) -> Vec<u8> {
    wrap("ack", internal_ext.as_bytes().to_vec(), log_id)
}
