//! Uso: `cargo run --release --example basico -- usuario`
//! (opcional: `--native` para assinar localmente, com a feature `native`;
//! e `FAISCA_API_KEY=...` para a chave do Euler Stream)

use faisca::{Event, GiftPhase, LiveClient};

#[tokio::main]
async fn main() -> faisca::Result<()> {
    let user = std::env::args().nth(1).unwrap_or_else(|| "usuario".into());
    #[allow(unused_mut)]
    let mut builder = LiveClient::builder(&user);
    #[cfg(feature = "native")]
    if std::env::args().any(|a| a == "--native") {
        builder = builder.native();
    }
    let mut live = builder.build()?.connect().await?;
    println!("⚡ conectado na live de @{user} (sala {})", live.room_id());

    while let Some(ev) = live.recv().await {
        match ev {
            Event::Gift(g) => {
                let fase = match g.phase {
                    GiftPhase::Single => "único",
                    GiftPhase::ComboProgress => "combo",
                    GiftPhase::ComboEnd => "fim do combo",
                    GiftPhase::ComboTimeout => "combo expirou",
                };
                println!(
                    "🎁 {} mandou +{} {} [{}] total={} id={} 💎{}",
                    g.user.unique_id,
                    g.delta,
                    g.gift.name,
                    fase,
                    g.total,
                    g.gift.id,
                    g.diamonds_delta()
                );
            }
            Event::Chat(c) => println!("💬 {}: {}", c.user.unique_id, c.comment),
            Event::Like(l) => println!(
                "❤️  {} curtiu +{} (live: {})",
                l.user.unique_id, l.count, l.total_likes
            ),
            Event::Follow(f) => println!("➕ {} seguiu", f.user.unique_id),
            Event::Share(s) => println!("🔗 {} compartilhou", s.user.unique_id),
            Event::Join(j) => println!("👋 {} entrou", j.user.unique_id),
            Event::ViewerCount(v) => println!("👀 {} assistindo", v.viewers),
            Event::Reconnecting { attempt } => println!("… reconectando (tentativa {attempt})"),
            Event::StreamEnd(r) => println!("🏁 live acabou: {r:?}"),
            Event::Disconnected { reason } => println!("desconectado: {reason}"),
            _ => {}
        }
    }
    let s = live.stats();
    println!(
        "presentes contados: {} | diamantes: {} | duplicatas descartadas: {}",
        s.gifts.gifts, s.gifts.diamonds, s.duplicates
    );
    Ok(())
}
