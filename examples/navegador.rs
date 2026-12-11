//! Modo navegador: sem chave, sem servidor de assinatura, só o Chrome instalado.
//! Uso: `cargo run --release --example navegador -- usuario`
//! Mostrar a janela (útil se aparecer captcha): `FAISCA_JANELA=1 cargo run ...`
//! Perfil fixo do Chrome (recomendado; veja `BrowserOptions::profile`):
//! `FAISCA_PERFIL=/caminho/da/pasta cargo run ...`

use faisca::{BrowserOptions, Event, LiveClient};

#[tokio::main]
async fn main() -> faisca::Result<()> {
    let user = std::env::args().nth(1).unwrap_or_else(|| "usuario".into());
    let opts = BrowserOptions {
        headless: std::env::var_os("FAISCA_JANELA").is_none(),
        profile: std::env::var_os("FAISCA_PERFIL").map(Into::into),
        ..Default::default()
    };
    let mut live = LiveClient::builder(&user)
        .browser_options(opts)
        .build()?
        .connect()
        .await?;
    println!(
        "⚡ conectado pelo navegador na live de @{user} (sala {})",
        live.room_id()
    );

    while let Some(ev) = live.recv().await {
        match ev {
            Event::Gift(g) => println!(
                "🎁 {} +{} {} (total {}, {:?})",
                g.user.unique_id, g.delta, g.gift.name, g.total, g.phase
            ),
            Event::Chat(c) => println!("💬 {}: {}", c.user.unique_id, c.comment),
            Event::Like(l) => println!("❤️  {} +{}", l.user.unique_id, l.count),
            Event::Join(j) => println!("👋 {} entrou", j.user.unique_id),
            Event::ViewerCount(v) => println!("👀 {} assistindo", v.viewers),
            Event::Disconnected { reason } => println!("desconectado: {reason}"),
            _ => {}
        }
    }
    Ok(())
}
