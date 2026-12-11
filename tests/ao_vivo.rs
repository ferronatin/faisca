//! Testes contra uma live de verdade. Só rodam com a variável
//! `FAISCA_TEST_USER` apontando para alguém que esteja transmitindo agora
//! (veja `https://www.tiktok.com/live`); sem ela, passam sem fazer nada —
//! assim a CI continua sem depender da rede.
//!
//! ```bash
//! FAISCA_TEST_USER=usuario cargo test --all-features --test ao_vivo -- --nocapture
//! ```
//!
//! O teste do modo navegador pede também `FAISCA_PERFIL`, a pasta de um
//! perfil do Chrome que já entrou no TikTok: com perfil novo o site costuma
//! mandar a página para o login (veja `BrowserOptions::profile`).
#![cfg(feature = "client")]

use std::time::Duration;

use faisca::{Event, LiveClient};

fn usuario() -> Option<String> {
    let u = std::env::var("FAISCA_TEST_USER").ok()?;
    let u = u.trim().trim_start_matches('@').to_owned();
    if u.is_empty() {
        None
    } else {
        Some(u)
    }
}

/// Lê eventos até ver `Connected` e pelo menos um evento da live.
async fn espera_eventos(mut live: faisca::LiveConnection) -> (bool, usize) {
    let mut conectado = false;
    let mut eventos = 0;
    let _ = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(ev) = live.recv().await {
            match ev {
                Event::Connected { .. } => conectado = true,
                Event::Disconnected { reason } => panic!("desconectou: {reason}"),
                Event::Reconnecting { .. } => {}
                ev => {
                    eventos += 1;
                    eprintln!("{ev:?}");
                    if eventos >= 3 {
                        break;
                    }
                }
            }
        }
    })
    .await;
    live.close().await;
    (conectado, eventos)
}

#[cfg(feature = "native")]
#[tokio::test]
async fn modo_nativo_ao_vivo() {
    let Some(usuario) = usuario() else {
        eprintln!("FAISCA_TEST_USER não definido: teste pulado");
        return;
    };
    let live = LiveClient::builder(&usuario)
        .native()
        .build()
        .unwrap()
        .connect()
        .await
        .expect("o modo nativo deveria conectar");
    let (conectado, eventos) = espera_eventos(live).await;
    assert!(conectado, "não chegou o evento Connected");
    assert!(eventos > 0, "nenhum evento da live em 60 s");
}

#[cfg(feature = "browser")]
#[tokio::test]
async fn modo_navegador_ao_vivo() {
    let Some(usuario) = usuario() else {
        eprintln!("FAISCA_TEST_USER não definido: teste pulado");
        return;
    };
    let Some(perfil) = std::env::var_os("FAISCA_PERFIL") else {
        eprintln!("FAISCA_PERFIL não definido: teste do navegador pulado");
        return;
    };
    let opts = faisca::BrowserOptions {
        profile: Some(perfil.into()),
        ..Default::default()
    };
    let live = LiveClient::builder(&usuario)
        .browser_options(opts)
        .build()
        .unwrap()
        .connect()
        .await
        .expect("o modo navegador deveria conectar com um perfil já aberto no TikTok");
    let (conectado, eventos) = espera_eventos(live).await;
    assert!(conectado, "não chegou o evento Connected");
    assert!(eventos > 0, "nenhum evento da live em 60 s");
}
