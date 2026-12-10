//! Eventos públicos, já limpos e fáceis de usar.

use crate::proto;

/// Quem fez a ação.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct User {
    /// ID numérico (estável, use como chave).
    pub id: u64,
    /// O @ do usuário, sem o `@`.
    pub unique_id: String,
    /// Nome de exibição.
    pub nickname: String,
    /// URL da foto de perfil (miniatura), se veio.
    pub avatar_url: Option<String>,
    /// ID seguro do TikTok.
    pub sec_uid: String,
}

impl User {
    pub(crate) fn from_proto(u: Option<proto::User>) -> Self {
        let Some(u) = u else { return Self::default() };
        Self {
            id: u.id.max(0) as u64,
            unique_id: u.display_id,
            nickname: u.nickname,
            avatar_url: u.avatar_thumb.and_then(|i| i.url_list.into_iter().next()),
            sec_uid: u.sec_uid,
        }
    }
}

/// Metadados comuns a todo evento vindo do TikTok.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Meta {
    /// ID único da mensagem no TikTok (usado para remover duplicatas).
    pub msg_id: u64,
    /// Sala da live.
    pub room_id: u64,
    /// Horário de criação no servidor, em milissegundos (0 se não veio).
    pub create_time_ms: u64,
    /// `true` se veio do histórico enviado na conexão (não é ao vivo).
    pub is_history: bool,
}

impl Meta {
    pub(crate) fn new(
        base_msg_id: i64,
        is_history: bool,
        c: Option<&proto::CommonMessageData>,
    ) -> Self {
        let (cid, room, time) = c.map_or((0, 0, 0), |c| (c.msg_id, c.room_id, c.create_time));
        let msg_id = if base_msg_id != 0 { base_msg_id } else { cid };
        Self {
            msg_id: msg_id.max(0) as u64,
            room_id: room.max(0) as u64,
            create_time_ms: time.max(0) as u64,
            is_history,
        }
    }
}

/// Informações do presente.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GiftInfo {
    /// ID do presente. **Use isto para mapear ações**, o nome muda com o idioma.
    pub id: u64,
    /// Nome (no idioma que o TikTok mandou).
    pub name: String,
    /// Custo unitário em diamantes.
    pub diamond_count: u32,
    /// URL da imagem.
    pub image_url: Option<String>,
    /// `true` se o presente pode ser mandado em combo (ex.: Rosa).
    pub streakable: bool,
}

/// Em que ponto do envio o presente está.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GiftPhase {
    /// Presente que não faz combo. Evento único e final.
    Single,
    /// Combo em andamento: chegaram `delta` presentes novos.
    ComboProgress,
    /// O combo terminou (o TikTok avisou). `total` é o total final.
    ComboEnd,
    /// O combo parou de receber atualizações e o TikTok nunca mandou o fim.
    /// A Faísca fecha o combo sozinha para você não ficar esperando.
    ComboTimeout,
}

/// Um presente recebido.
///
/// # Como contar sem erro
///
/// - **Reagir na hora, a cada presente:** some `delta`. A Faísca garante que,
///   somando o `delta` de todos os eventos, você tem exatamente o número de
///   presentes enviados, sem contar em dobro, mesmo com duplicatas,
///   reconexões ou mensagens fora de ordem.
/// - **Reagir só uma vez, no fim do combo:** use [`GiftEvent::is_final`] e `total`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GiftEvent {
    pub meta: Meta,
    /// Quem mandou.
    pub user: User,
    /// Para quem foi (em lives com convidados). `None` = o dono da live.
    pub to_user: Option<User>,
    pub gift: GiftInfo,
    pub phase: GiftPhase,
    /// Presentes **novos** neste evento. Pode ser 0 em [`GiftPhase::ComboEnd`]
    /// ou [`GiftPhase::ComboTimeout`] quando tudo já foi contado antes.
    pub delta: u32,
    /// Total acumulado do combo até agora.
    pub total: u32,
    /// Identifica o combo. Eventos do mesmo combo têm o mesmo `streak_id`.
    pub streak_id: u64,
}

impl GiftEvent {
    /// `true` quando este é o último evento deste envio
    /// ([`GiftPhase::Single`], [`GiftPhase::ComboEnd`] ou [`GiftPhase::ComboTimeout`]).
    pub fn is_final(&self) -> bool {
        !matches!(self.phase, GiftPhase::ComboProgress)
    }
    /// Diamantes novos neste evento (`delta × custo`).
    pub fn diamonds_delta(&self) -> u64 {
        u64::from(self.delta) * u64::from(self.gift.diamond_count)
    }
    /// Diamantes do combo inteiro até agora (`total × custo`).
    pub fn diamonds_total(&self) -> u64 {
        u64::from(self.total) * u64::from(self.gift.diamond_count)
    }
}

/// Comentário no chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatEvent {
    pub meta: Meta,
    pub user: User,
    pub comment: String,
    pub language: String,
}

/// Curtidas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LikeEvent {
    pub meta: Meta,
    pub user: User,
    /// Curtidas novas deste usuário neste evento.
    pub count: u32,
    /// Total de curtidas da live (informado pelo TikTok).
    pub total_likes: u64,
}

/// Alguém entrou na live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinEvent {
    pub meta: Meta,
    pub user: User,
    pub viewer_count: u32,
}

/// Seguiu ou compartilhou (ou outra ação social).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocialEvent {
    pub meta: Meta,
    pub user: User,
    /// Chave do texto do TikTok (ex.: `pm_mt_guidance_viewer_follow`).
    pub key: String,
}

/// Número de espectadores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerCountEvent {
    pub meta: Meta,
    /// Pessoas assistindo agora.
    pub viewers: u64,
    /// Total de pessoas que passaram pela live.
    pub total_viewers: u64,
}

/// Por que a live acabou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEndReason {
    /// O dono encerrou.
    Ended,
    /// O TikTok suspendeu.
    Suspended,
}

/// Tudo que a Faísca entrega.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// Conectado e dentro da sala.
    Connected {
        room_id: u64,
    },
    Gift(GiftEvent),
    Chat(ChatEvent),
    Like(LikeEvent),
    Join(JoinEvent),
    Follow(SocialEvent),
    Share(SocialEvent),
    /// Ação social que não é seguir nem compartilhar.
    Social(SocialEvent),
    ViewerCount(ViewerCountEvent),
    /// O dono pausou a live.
    StreamPaused,
    /// O dono voltou da pausa.
    StreamResumed,
    /// A live acabou. Depois disso a conexão é fechada.
    StreamEnd(StreamEndReason),
    /// A conexão caiu e a Faísca está reconectando (os presentes não serão contados em dobro).
    Reconnecting {
        attempt: u32,
    },
    /// Desconectado de vez.
    Disconnected {
        reason: String,
    },
    /// Mensagem que a Faísca não decodifica (só com `emit_raw` ligado).
    Raw {
        method: String,
        payload: bytes::Bytes,
    },
}
