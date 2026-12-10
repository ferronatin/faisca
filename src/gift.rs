//! Rastreador de combos de presentes: o coração da contagem exata.
//!
//! Como o TikTok manda presentes combáveis (ex.: Rosa):
//!
//! ```text
//! repeat_count=1 repeat_end=0   ← combo começou
//! repeat_count=4 repeat_end=0   ← pode pular números (o TikTok agrupa)
//! repeat_count=9 repeat_end=0
//! repeat_count=9 repeat_end=1   ← fim, com o total
//! ```
//!
//! Problemas que este módulo resolve e que fazem outras bibliotecas contar errado:
//! - contar o mesmo presente duas vezes (progresso + fim);
//! - mensagens duplicadas ou fora de ordem (uma contagem menor depois de uma maior);
//! - fim de combo repetido ou progresso atrasado chegando depois do fim;
//! - combo que nunca recebe o fim (o usuário fechou o app, a rede caiu).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::events::{GiftEvent, GiftInfo, GiftPhase, Meta, User};

/// Configuração do rastreador.
#[derive(Debug, Clone, Copy)]
pub struct GiftTrackerConfig {
    /// Fecha um combo sem atualizações há este tempo (gera [`GiftPhase::ComboTimeout`]).
    pub streak_timeout: Duration,
    /// Por quanto tempo lembrar de combos encerrados, para ignorar mensagens atrasadas.
    pub ended_memory: Duration,
    /// Limite de combos abertos ao mesmo tempo (proteção de memória).
    pub max_open_streaks: usize,
}

impl Default for GiftTrackerConfig {
    fn default() -> Self {
        Self {
            streak_timeout: Duration::from_secs(10),
            ended_memory: Duration::from_secs(60),
            max_open_streaks: 50_000,
        }
    }
}

/// Dados de entrada já extraídos da mensagem de presente.
#[derive(Debug, Clone)]
pub struct GiftInput {
    pub meta: Meta,
    pub user: User,
    pub to_user: Option<User>,
    pub gift: GiftInfo,
    /// `repeat_count` bruto do TikTok.
    pub repeat_count: i32,
    /// `repeat_end` bruto do TikTok.
    pub repeat_end: bool,
    /// `group_id` bruto (identifica o combo; 0 se não veio).
    pub group_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    user: u64,
    gift: u64,
    group: i64,
    to: u64,
}

#[derive(Debug)]
struct Open {
    streak_id: u64,
    counted: u32,
    last_seen: Instant,
    // Guardado para montar o evento de timeout.
    meta: Meta,
    user: User,
    to_user: Option<User>,
    gift: GiftInfo,
}

#[derive(Debug, Clone, Copy)]
struct Ended {
    total: u32,
    at: Instant,
}

/// Estatísticas acumuladas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GiftStats {
    /// Soma de todos os `delta` entregues.
    pub gifts: u64,
    /// Soma de todos os diamantes entregues.
    pub diamonds: u64,
    /// Mensagens de presente ignoradas por serem repetidas, atrasadas ou sem novidade.
    pub suppressed: u64,
}

/// Converte mensagens de presente brutas em [`GiftEvent`]s com `delta` exato.
#[derive(Debug)]
pub struct GiftTracker {
    cfg: GiftTrackerConfig,
    open: HashMap<Key, Open>,
    ended: HashMap<Key, Ended>,
    next_id: u64,
    stats: GiftStats,
}

impl Default for GiftTracker {
    fn default() -> Self {
        Self::new(GiftTrackerConfig::default())
    }
}

impl GiftTracker {
    pub fn new(cfg: GiftTrackerConfig) -> Self {
        Self {
            cfg,
            open: HashMap::new(),
            ended: HashMap::new(),
            next_id: 1,
            stats: GiftStats::default(),
        }
    }

    pub fn stats(&self) -> GiftStats {
        self.stats
    }

    /// Quantos combos estão abertos agora.
    pub fn open_streaks(&self) -> usize {
        self.open.len()
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn emit(&mut self, ev: GiftEvent) -> Option<GiftEvent> {
        self.stats.gifts += u64::from(ev.delta);
        self.stats.diamonds += ev.diamonds_delta();
        Some(ev)
    }

    fn suppress(&mut self) -> Option<GiftEvent> {
        self.stats.suppressed += 1;
        None
    }

    /// Processa uma mensagem de presente. Retorna `None` quando a mensagem não traz
    /// nada novo (duplicata, atrasada, contagem que não subiu).
    pub fn process(&mut self, input: GiftInput, now: Instant) -> Option<GiftEvent> {
        // Contagem bruta: valores <= 0 viram 1 (um presente chegou, afinal).
        let count = u32::try_from(input.repeat_count).unwrap_or(0).max(1);

        if !input.gift.streakable {
            let id = self.new_id();
            return self.emit(GiftEvent {
                meta: input.meta,
                user: input.user,
                to_user: input.to_user,
                gift: input.gift,
                phase: GiftPhase::Single,
                delta: count,
                total: count,
                streak_id: id,
            });
        }

        let key = Key {
            user: input.user.id,
            gift: input.gift.id,
            group: input.group_id,
            to: input.to_user.as_ref().map_or(0, |u| u.id),
        };

        // Combo que já foi encerrado. Com group_id (que identifica o combo), qualquer
        // mensagem nova é atrasada ou repetida, a não ser que traga uma contagem maior.
        // Sem group_id não dá para distinguir de um combo novo, então só ignoramos
        // fins repetidos com contagem que não passou do total.
        if !self.open.contains_key(&key) {
            if let Some(end) = self.ended.get(&key).copied() {
                let has_group = input.group_id != 0;
                if count <= end.total && (has_group || input.repeat_end) {
                    return self.suppress();
                }
                if has_group && count > end.total {
                    // O TikTok "reabriu" o combo com mais presentes: conta só a diferença.
                    self.ended.remove(&key);
                    let delta = count - end.total;
                    return self.start_or_finish(key, input, count, delta, now);
                }
                self.ended.remove(&key);
            }
        }

        match self.open.get_mut(&key) {
            Some(open) => {
                open.last_seen = now;
                let prev = open.counted;
                let delta = count.saturating_sub(prev);
                if input.repeat_end {
                    let open = self.open.remove(&key).expect("existe");
                    let total = count.max(prev);
                    self.ended.insert(key, Ended { total, at: now });
                    return self.emit(GiftEvent {
                        meta: input.meta,
                        user: input.user,
                        to_user: input.to_user,
                        gift: input.gift,
                        phase: GiftPhase::ComboEnd,
                        delta,
                        total,
                        streak_id: open.streak_id,
                    });
                }
                if delta == 0 {
                    return self.suppress();
                }
                open.counted = count;
                let streak_id = open.streak_id;
                self.emit(GiftEvent {
                    meta: input.meta,
                    user: input.user,
                    to_user: input.to_user,
                    gift: input.gift,
                    phase: GiftPhase::ComboProgress,
                    delta,
                    total: count,
                    streak_id,
                })
            }
            None => self.start_or_finish(key, input, count, count, now),
        }
    }

    fn start_or_finish(
        &mut self,
        key: Key,
        input: GiftInput,
        count: u32,
        delta: u32,
        now: Instant,
    ) -> Option<GiftEvent> {
        let streak_id = self.new_id();
        if input.repeat_end {
            // Combo inteiro numa mensagem só (ou entramos já no fim).
            self.ended.insert(
                key,
                Ended {
                    total: count,
                    at: now,
                },
            );
            return self.emit(GiftEvent {
                meta: input.meta,
                user: input.user,
                to_user: input.to_user,
                gift: input.gift,
                phase: GiftPhase::ComboEnd,
                delta,
                total: count,
                streak_id,
            });
        }
        if self.open.len() >= self.cfg.max_open_streaks {
            self.evict_oldest();
        }
        self.open.insert(
            key,
            Open {
                streak_id,
                counted: count,
                last_seen: now,
                meta: input.meta,
                user: input.user.clone(),
                to_user: input.to_user.clone(),
                gift: input.gift.clone(),
            },
        );
        self.emit(GiftEvent {
            meta: input.meta,
            user: input.user,
            to_user: input.to_user,
            gift: input.gift,
            phase: GiftPhase::ComboProgress,
            delta,
            total: count,
            streak_id,
        })
    }

    fn evict_oldest(&mut self) {
        if let Some(k) = self
            .open
            .iter()
            .min_by_key(|(_, o)| o.last_seen)
            .map(|(k, _)| *k)
        {
            self.open.remove(&k);
        }
    }

    /// Fecha combos parados e limpa memória antiga. Chame periodicamente
    /// (o cliente da Faísca já chama a cada segundo).
    pub fn sweep(&mut self, now: Instant, out: &mut Vec<GiftEvent>) {
        let timeout = self.cfg.streak_timeout;
        let expired: Vec<Key> = self
            .open
            .iter()
            .filter(|(_, o)| now.saturating_duration_since(o.last_seen) >= timeout)
            .map(|(k, _)| *k)
            .collect();
        for key in expired {
            let o = self.open.remove(&key).expect("existe");
            self.ended.insert(
                key,
                Ended {
                    total: o.counted,
                    at: now,
                },
            );
            out.push(GiftEvent {
                meta: o.meta,
                user: o.user,
                to_user: o.to_user,
                gift: o.gift,
                phase: GiftPhase::ComboTimeout,
                delta: 0,
                total: o.counted,
                streak_id: o.streak_id,
            });
        }
        let mem = self.cfg.ended_memory;
        self.ended
            .retain(|_, e| now.saturating_duration_since(e.at) < mem);
    }
}
