//! Testes da contagem de presentes: o diferencial da Faísca.

use std::time::{Duration, Instant};

use faisca::{GiftInfo, GiftInput, GiftPhase, GiftTracker, GiftTrackerConfig, Meta, User};

fn user(id: u64) -> User {
    User {
        id,
        unique_id: format!("u{id}"),
        ..Default::default()
    }
}

fn rosa() -> GiftInfo {
    GiftInfo {
        id: 5655,
        name: "Rose".into(),
        diamond_count: 1,
        image_url: None,
        streakable: true,
    }
}

fn leao() -> GiftInfo {
    GiftInfo {
        id: 6369,
        name: "Lion".into(),
        diamond_count: 29999,
        image_url: None,
        streakable: false,
    }
}

fn msg(u: u64, gift: GiftInfo, count: i32, end: bool, group: i64) -> GiftInput {
    GiftInput {
        meta: Meta::default(),
        user: user(u),
        to_user: None,
        gift,
        repeat_count: count,
        repeat_end: end,
        group_id: group,
    }
}

/// Soma os deltas de uma sequência de mensagens.
fn total(tr: &mut GiftTracker, t0: Instant, msgs: Vec<GiftInput>) -> (u32, Vec<GiftPhase>) {
    let mut sum = 0;
    let mut phases = vec![];
    for m in msgs {
        if let Some(ev) = tr.process(m, t0) {
            sum += ev.delta;
            phases.push(ev.phase);
        }
    }
    (sum, phases)
}

#[test]
fn presente_unico_conta_uma_vez() {
    let mut tr = GiftTracker::default();
    let ev = tr
        .process(msg(1, leao(), 1, true, 0), Instant::now())
        .unwrap();
    assert_eq!(ev.phase, GiftPhase::Single);
    assert_eq!((ev.delta, ev.total), (1, 1));
    assert!(ev.is_final());
    assert_eq!(ev.diamonds_delta(), 29999);
}

#[test]
fn combo_normal_soma_exata() {
    let mut tr = GiftTracker::default();
    let t = Instant::now();
    let (sum, phases) = total(
        &mut tr,
        t,
        vec![
            msg(1, rosa(), 1, false, 77),
            msg(1, rosa(), 2, false, 77),
            msg(1, rosa(), 3, false, 77),
            msg(1, rosa(), 3, true, 77),
        ],
    );
    assert_eq!(sum, 3, "progresso + fim não pode contar em dobro");
    assert_eq!(
        phases,
        vec![
            GiftPhase::ComboProgress,
            GiftPhase::ComboProgress,
            GiftPhase::ComboProgress,
            GiftPhase::ComboEnd
        ]
    );
    assert_eq!(tr.open_streaks(), 0);
}

#[test]
fn combo_com_saltos_de_contagem() {
    let mut tr = GiftTracker::default();
    let (sum, _) = total(
        &mut tr,
        Instant::now(),
        vec![
            msg(1, rosa(), 1, false, 5),
            msg(1, rosa(), 5, false, 5),
            msg(1, rosa(), 12, false, 5),
            msg(1, rosa(), 15, true, 5),
        ],
    );
    assert_eq!(sum, 15);
}

#[test]
fn contagem_fora_de_ordem_nao_desconta_nem_duplica() {
    let mut tr = GiftTracker::default();
    let (sum, _) = total(
        &mut tr,
        Instant::now(),
        vec![
            msg(1, rosa(), 1, false, 9),
            msg(1, rosa(), 4, false, 9),
            msg(1, rosa(), 2, false, 9), // atrasada
            msg(1, rosa(), 4, false, 9), // repetida
            msg(1, rosa(), 6, true, 9),
        ],
    );
    assert_eq!(sum, 6);
    assert_eq!(tr.stats().suppressed, 2);
}

#[test]
fn fim_repetido_e_progresso_atrasado_sao_ignorados() {
    let mut tr = GiftTracker::default();
    let (sum, _) = total(
        &mut tr,
        Instant::now(),
        vec![
            msg(1, rosa(), 1, false, 3),
            msg(1, rosa(), 10, true, 3),
            msg(1, rosa(), 10, true, 3), // fim repetido
            msg(1, rosa(), 7, false, 3), // progresso atrasado
        ],
    );
    assert_eq!(sum, 10);
}

#[test]
fn combo_inteiro_numa_mensagem() {
    let mut tr = GiftTracker::default();
    let ev = tr
        .process(msg(1, rosa(), 99, true, 4), Instant::now())
        .unwrap();
    assert_eq!(
        (ev.phase, ev.delta, ev.total),
        (GiftPhase::ComboEnd, 99, 99)
    );
}

#[test]
fn combos_simultaneos_de_usuarios_diferentes() {
    let mut tr = GiftTracker::default();
    let (sum, _) = total(
        &mut tr,
        Instant::now(),
        vec![
            msg(1, rosa(), 1, false, 1),
            msg(2, rosa(), 1, false, 2),
            msg(1, rosa(), 3, false, 1),
            msg(2, rosa(), 5, false, 2),
            msg(2, rosa(), 5, true, 2),
            msg(1, rosa(), 4, true, 1),
        ],
    );
    assert_eq!(sum, 9);
}

#[test]
fn sem_group_id_dois_combos_seguidos_contam_os_dois() {
    let mut tr = GiftTracker::default();
    let (sum, _) = total(
        &mut tr,
        Instant::now(),
        vec![
            msg(1, rosa(), 1, false, 0),
            msg(1, rosa(), 3, true, 0),
            // novo combo do mesmo usuário com o mesmo presente
            msg(1, rosa(), 1, false, 0),
            msg(1, rosa(), 2, true, 0),
        ],
    );
    assert_eq!(sum, 5);
}

#[test]
fn combo_sem_fim_expira_sozinho() {
    let cfg = GiftTrackerConfig {
        streak_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let mut tr = GiftTracker::new(cfg);
    let t0 = Instant::now();
    tr.process(msg(1, rosa(), 4, false, 8), t0).unwrap();
    let mut out = vec![];
    tr.sweep(t0 + Duration::from_secs(4), &mut out);
    assert!(out.is_empty());
    tr.sweep(t0 + Duration::from_secs(6), &mut out);
    assert_eq!(out.len(), 1);
    assert_eq!(
        (out[0].phase, out[0].delta, out[0].total),
        (GiftPhase::ComboTimeout, 0, 4)
    );
    // Um fim atrasado depois do timeout não conta de novo.
    assert!(tr
        .process(msg(1, rosa(), 4, true, 8), t0 + Duration::from_secs(7))
        .is_none());
    assert_eq!(tr.stats().gifts, 4);
}

#[test]
fn fim_atrasado_com_mais_presentes_conta_so_a_diferenca() {
    let cfg = GiftTrackerConfig {
        streak_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let mut tr = GiftTracker::new(cfg);
    let t0 = Instant::now();
    tr.process(msg(1, rosa(), 4, false, 8), t0).unwrap();
    tr.sweep(t0 + Duration::from_secs(6), &mut vec![]);
    let ev = tr
        .process(msg(1, rosa(), 6, true, 8), t0 + Duration::from_secs(7))
        .unwrap();
    assert_eq!(ev.delta, 2);
    assert_eq!(tr.stats().gifts, 6);
}

#[test]
fn contagem_invalida_vira_um() {
    let mut tr = GiftTracker::default();
    let ev = tr
        .process(msg(1, leao(), -5, true, 0), Instant::now())
        .unwrap();
    assert_eq!(ev.delta, 1);
    let ev = tr
        .process(msg(1, leao(), 0, true, 0), Instant::now())
        .unwrap();
    assert_eq!(ev.delta, 1);
}

#[test]
fn streak_id_igual_no_mesmo_combo() {
    let mut tr = GiftTracker::default();
    let t = Instant::now();
    let a = tr.process(msg(1, rosa(), 1, false, 1), t).unwrap();
    let b = tr.process(msg(1, rosa(), 2, true, 1), t).unwrap();
    let c = tr.process(msg(2, rosa(), 1, true, 2), t).unwrap();
    assert_eq!(a.streak_id, b.streak_id);
    assert_ne!(a.streak_id, c.streak_id);
}

/// Simulação aleatória: muitos combos intercalados, com duplicatas e fora de ordem.
/// A soma dos deltas tem que bater exatamente com o total real enviado.
#[test]
fn simulacao_aleatoria_soma_sempre_bate() {
    let mut seed: u64 = 0x5eed_f00d;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _round in 0..200 {
        let mut tr = GiftTracker::default();
        let t = Instant::now();
        let mut real_total = 0u32;
        let mut msgs = vec![];
        for streak in 0..(1 + rnd(20)) {
            let u = 1 + rnd(5);
            let group = 1000 + streak as i64;
            let final_count = 1 + rnd(50) as i32;
            real_total += final_count as u32;
            let mut c = 0;
            while c < final_count {
                c = (c + 1 + rnd(4) as i32).min(final_count);
                msgs.push(msg(u, rosa(), c, false, group));
                if rnd(4) == 0 {
                    msgs.push(msg(u, rosa(), c, false, group)); // duplicata
                }
            }
            msgs.push(msg(u, rosa(), final_count, true, group));
            if rnd(3) == 0 {
                msgs.push(msg(u, rosa(), final_count, true, group)); // fim repetido
            }
        }
        // Embaralha levemente (troca vizinhos): simula fora de ordem.
        for i in 1..msgs.len() {
            if rnd(6) == 0 {
                msgs.swap(i - 1, i);
            }
        }
        let (sum, _) = total(&mut tr, t, msgs);
        assert_eq!(sum, real_total);
    }
}
