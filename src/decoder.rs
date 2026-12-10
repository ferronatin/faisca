//! Transforma lotes de mensagens do TikTok em [`Event`]s.
//!
//! Não depende de rede: dá para usar com qualquer transporte (inclusive em WASM
//! ou por trás de uma ponte para JavaScript).

use std::time::Instant;

use prost::Message;

use crate::dedup::Dedup;
use crate::events::*;
use crate::gift::{GiftInput, GiftStats, GiftTracker, GiftTrackerConfig};
use crate::proto::{self, control_action, BaseProtoMessage, ProtoMessageFetchResult};

/// Quais tipos de evento decodificar. Desligar o que você não usa deixa tudo
/// ainda mais rápido: a mensagem nem é decodificada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventFilter {
    pub gifts: bool,
    pub chat: bool,
    pub likes: bool,
    pub joins: bool,
    pub social: bool,
    pub viewers: bool,
}

impl Default for EventFilter {
    fn default() -> Self {
        Self::ALL
    }
}

impl EventFilter {
    pub const ALL: Self = Self {
        gifts: true,
        chat: true,
        likes: true,
        joins: true,
        social: true,
        viewers: true,
    };
    pub const NONE: Self = Self {
        gifts: false,
        chat: false,
        likes: false,
        joins: false,
        social: false,
        viewers: false,
    };
}

/// Configuração do decodificador.
#[derive(Debug, Clone)]
pub struct DecoderConfig {
    pub filter: EventFilter,
    /// Entregar eventos do histórico enviado na conexão. **Padrão: não**, para um
    /// jogo não disparar ações por presentes antigos.
    pub emit_history: bool,
    /// Entregar [`Event::Raw`] para mensagens que a Faísca não conhece.
    pub emit_raw: bool,
    /// Quantos IDs de mensagem lembrar para descartar duplicatas.
    pub dedup_capacity: usize,
    pub gifts: GiftTrackerConfig,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        Self {
            filter: EventFilter::ALL,
            emit_history: false,
            emit_raw: false,
            dedup_capacity: 8192,
            gifts: GiftTrackerConfig::default(),
        }
    }
}

/// Estatísticas do decodificador.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecoderStats {
    pub messages: u64,
    pub duplicates: u64,
    pub decode_errors: u64,
    pub gifts: GiftStats,
}

/// Decodificador com estado (duplicatas e combos de presentes).
#[derive(Debug)]
pub struct Decoder {
    cfg: DecoderConfig,
    dedup: Dedup,
    gifts: GiftTracker,
    stats: DecoderStats,
    sweep_buf: Vec<GiftEvent>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new(DecoderConfig::default())
    }
}

impl Decoder {
    pub fn new(cfg: DecoderConfig) -> Self {
        Self {
            dedup: Dedup::new(cfg.dedup_capacity),
            gifts: GiftTracker::new(cfg.gifts),
            cfg,
            stats: DecoderStats::default(),
            sweep_buf: Vec::new(),
        }
    }

    pub fn stats(&self) -> DecoderStats {
        DecoderStats {
            gifts: self.gifts.stats(),
            ..self.stats
        }
    }

    /// Processa um lote inteiro, adicionando os eventos em `out`.
    pub fn process(
        &mut self,
        result: &ProtoMessageFetchResult,
        now: Instant,
        out: &mut Vec<Event>,
    ) {
        for m in &result.messages {
            self.process_message(m, now, out);
        }
    }

    /// Fecha combos parados (gera [`GiftPhase::ComboTimeout`]).
    pub fn sweep(&mut self, now: Instant, out: &mut Vec<Event>) {
        self.gifts.sweep(now, &mut self.sweep_buf);
        out.extend(self.sweep_buf.drain(..).map(Event::Gift));
    }

    /// Processa uma única mensagem.
    pub fn process_message(&mut self, m: &BaseProtoMessage, now: Instant, out: &mut Vec<Event>) {
        self.stats.messages += 1;
        if m.is_history && !self.cfg.emit_history {
            // Ainda marcamos como visto, para não repetir se vier de novo ao vivo.
            self.dedup.insert(m.msg_id.max(0) as u64);
            return;
        }
        let f = self.cfg.filter;
        let wanted = match m.method.as_str() {
            "WebcastGiftMessage" => f.gifts,
            "WebcastChatMessage" => f.chat,
            "WebcastLikeMessage" => f.likes,
            "WebcastMemberMessage" => f.joins,
            "WebcastSocialMessage" => f.social,
            "WebcastRoomUserSeqMessage" => f.viewers,
            "WebcastControlMessage" => true,
            _ => {
                if self.cfg.emit_raw && self.dedup.insert(m.msg_id.max(0) as u64) {
                    out.push(Event::Raw {
                        method: m.method.clone(),
                        payload: m.payload.clone(),
                    });
                }
                return;
            }
        };
        if !wanted {
            return;
        }
        if !self.dedup.insert(m.msg_id.max(0) as u64) {
            self.stats.duplicates += 1;
            return;
        }
        if self.decode_known(m, now, out).is_err() {
            self.stats.decode_errors += 1;
        }
    }

    fn decode_known(
        &mut self,
        m: &BaseProtoMessage,
        now: Instant,
        out: &mut Vec<Event>,
    ) -> Result<(), prost::DecodeError> {
        let p = m.payload.clone(); // Bytes: clone é só um contador, sem cópia
        let h = m.is_history;
        match m.method.as_str() {
            "WebcastGiftMessage" => {
                let g = proto::GiftMessage::decode(p)?;
                let meta = Meta::new(m.msg_id, h, g.common.as_ref());
                let gift = g.gift.unwrap_or_default();
                let gift_id = if gift.id != 0 { gift.id } else { g.gift_id };
                let input = GiftInput {
                    meta,
                    user: User::from_proto(g.user),
                    to_user: g
                        .to_user
                        .filter(|u| u.id != 0)
                        .map(|u| User::from_proto(Some(u))),
                    gift: GiftInfo {
                        id: gift_id.max(0) as u64,
                        name: gift.name,
                        diamond_count: gift.diamond_count.max(0) as u32,
                        image_url: gift.image.and_then(|i| i.url_list.into_iter().next()),
                        streakable: gift.r#type == 1,
                    },
                    repeat_count: g.repeat_count,
                    repeat_end: g.repeat_end == 1,
                    group_id: g.group_id,
                };
                if let Some(ev) = self.gifts.process(input, now) {
                    out.push(Event::Gift(ev));
                }
            }
            "WebcastChatMessage" => {
                let c = proto::ChatMessage::decode(p)?;
                out.push(Event::Chat(ChatEvent {
                    meta: Meta::new(m.msg_id, h, c.common.as_ref()),
                    user: User::from_proto(c.user),
                    comment: c.content,
                    language: c.content_language,
                }));
            }
            "WebcastLikeMessage" => {
                let l = proto::LikeMessage::decode(p)?;
                out.push(Event::Like(LikeEvent {
                    meta: Meta::new(m.msg_id, h, l.common.as_ref()),
                    user: User::from_proto(l.user),
                    count: l.count.max(0) as u32,
                    total_likes: l.total.max(0) as u64,
                }));
            }
            "WebcastMemberMessage" => {
                let j = proto::MemberMessage::decode(p)?;
                out.push(Event::Join(JoinEvent {
                    meta: Meta::new(m.msg_id, h, j.common.as_ref()),
                    user: User::from_proto(j.user),
                    viewer_count: j.member_count.max(0) as u32,
                }));
            }
            "WebcastSocialMessage" => {
                let s = proto::SocialMessage::decode(p)?;
                let meta = Meta::new(m.msg_id, h, s.common.as_ref());
                let key = s
                    .common
                    .and_then(|c| c.display_text)
                    .map(|t| t.key)
                    .unwrap_or_default();
                let ev = SocialEvent {
                    meta,
                    user: User::from_proto(s.user),
                    key,
                };
                let lower = ev.key.to_ascii_lowercase();
                out.push(if lower.contains("follow") {
                    Event::Follow(ev)
                } else if lower.contains("share") {
                    Event::Share(ev)
                } else {
                    Event::Social(ev)
                });
            }
            "WebcastRoomUserSeqMessage" => {
                let r = proto::RoomUserSeqMessage::decode(p)?;
                out.push(Event::ViewerCount(ViewerCountEvent {
                    meta: Meta::new(m.msg_id, h, r.common.as_ref()),
                    viewers: r.total.max(0) as u64,
                    total_viewers: r.total_user.max(0) as u64,
                }));
            }
            "WebcastControlMessage" => {
                let c = proto::ControlMessage::decode(p)?;
                match c.action {
                    control_action::STREAM_ENDED => {
                        out.push(Event::StreamEnd(StreamEndReason::Ended))
                    }
                    control_action::STREAM_SUSPENDED => {
                        out.push(Event::StreamEnd(StreamEndReason::Suspended))
                    }
                    control_action::STREAM_PAUSED => out.push(Event::StreamPaused),
                    control_action::STREAM_UNPAUSED => out.push(Event::StreamResumed),
                    _ => {}
                }
            }
            _ => unreachable!("filtrado antes"),
        }
        Ok(())
    }
}
