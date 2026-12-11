//! `faisca`: linha de comando para acompanhar uma live do TikTok.
//!
//! ```text
//! faisca <usuario> [opções]
//! ```
//!
//! Por padrão assina localmente (modo nativo): sem chave, sem servidor e sem
//! navegador. Rode `faisca --ajuda` para ver as opções.

use std::io::Write;
use std::process::ExitCode;

use faisca::{BrowserOptions, Event, EventFilter, GiftPhase, LiveClient, User};
use serde_json::{json, Value};

const AJUDA: &str = "\
faisca — eventos de uma live do TikTok no terminal

Uso:
  faisca <usuario> [opções]

<usuario> pode ser `usuario`, `@usuario` ou a URL da live.

Modo de conexão (escolha um; o padrão é --nativo):
  --nativo            assina localmente, sem chave e sem navegador
  --navegador         usa o Chrome instalado
  --euler             usa o servidor do Euler Stream (chave em --chave ou FAISCA_API_KEY)

Opções:
  --presentes         mostra só os presentes (sem chat, curtidas, entradas...)
  --json              uma linha JSON por evento (para ler de outro programa)
  --perfil <pasta>    perfil fixo do Chrome no modo navegador
  --janela            mostra a janela do Chrome no modo navegador
  --chave <chave>     chave do Euler Stream
  --historico         inclui as mensagens antigas que chegam ao conectar
  --reconexoes <n>    tentativas de reconexão seguidas (padrão: 5)
  -h, --ajuda         mostra esta ajuda
  -V, --versao        mostra a versão

Exemplos:
  faisca @usuario
  faisca @usuario --presentes
  faisca @usuario --json > eventos.jsonl
  faisca @usuario --navegador --perfil C:\\faisca\\perfil
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modo {
    Nativo,
    Navegador,
    Euler,
}

#[derive(Debug)]
struct Opcoes {
    usuario: String,
    modo: Modo,
    json: bool,
    presentes: bool,
    perfil: Option<String>,
    janela: bool,
    chave: Option<String>,
    historico: bool,
    reconexoes: Option<u32>,
}

/// Lê os argumentos. `Ok(None)` quando só era para mostrar ajuda ou versão.
fn ler_argumentos(args: impl IntoIterator<Item = String>) -> Result<Option<Opcoes>, String> {
    let mut args = args.into_iter();
    let mut usuario = None;
    let mut modo = Modo::Nativo;
    let mut json = false;
    let mut presentes = false;
    let mut perfil = None;
    let mut janela = false;
    let mut chave = None;
    let mut historico = false;
    let mut reconexoes = None;

    while let Some(arg) = args.next() {
        let mut valor = |nome: &str| {
            args.next()
                .ok_or_else(|| format!("{nome} precisa de um valor"))
        };
        match arg.as_str() {
            "-h" | "--ajuda" | "--help" => {
                print!("{AJUDA}");
                return Ok(None);
            }
            "-V" | "--versao" | "--version" => {
                println!("faisca {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--nativo" | "--native" => modo = Modo::Nativo,
            "--navegador" | "--browser" => modo = Modo::Navegador,
            "--euler" => modo = Modo::Euler,
            "--json" => json = true,
            "--presentes" | "--gifts" => presentes = true,
            "--janela" => janela = true,
            "--historico" => historico = true,
            "--perfil" => perfil = Some(valor("--perfil")?),
            "--chave" => chave = Some(valor("--chave")?),
            "--reconexoes" => {
                let v = valor("--reconexoes")?;
                reconexoes = Some(
                    v.parse()
                        .map_err(|_| format!("--reconexoes espera um número, não {v:?}"))?,
                );
            }
            outro if outro.starts_with('-') => {
                return Err(format!("opção desconhecida: {outro} (veja faisca --ajuda)"));
            }
            _ if usuario.is_some() => {
                return Err(format!("usuário informado duas vezes: {arg}"));
            }
            _ => usuario = Some(arg),
        }
    }

    let usuario = usuario.ok_or("faltou o usuário (veja faisca --ajuda)")?;
    if (perfil.is_some() || janela) && modo != Modo::Navegador {
        return Err("--perfil e --janela só valem com --navegador".into());
    }
    Ok(Some(Opcoes {
        usuario,
        modo,
        json,
        presentes,
        perfil,
        janela,
        chave,
        historico,
        reconexoes,
    }))
}

fn usuario_json(u: &User) -> Value {
    json!({ "id": u.id, "unique_id": u.unique_id, "nickname": u.nickname })
}

fn fase(f: GiftPhase) -> &'static str {
    match f {
        GiftPhase::Single => "unico",
        GiftPhase::ComboProgress => "combo",
        GiftPhase::ComboEnd => "fim_do_combo",
        GiftPhase::ComboTimeout => "combo_expirou",
    }
}

/// O evento como JSON (`None` para eventos que não interessam fora daqui).
fn evento_json(ev: &Event) -> Option<Value> {
    Some(match ev {
        Event::Connected { room_id } => json!({ "tipo": "conectado", "sala": room_id }),
        Event::Gift(g) => json!({
            "tipo": "presente",
            "usuario": usuario_json(&g.user),
            "presente": { "id": g.gift.id, "nome": g.gift.name, "diamantes": g.gift.diamond_count },
            "fase": fase(g.phase),
            "delta": g.delta,
            "total": g.total,
            "diamantes_delta": g.diamonds_delta(),
            "combo": g.streak_id,
        }),
        Event::Chat(c) => json!({
            "tipo": "chat", "usuario": usuario_json(&c.user), "texto": c.comment,
        }),
        Event::Like(l) => json!({
            "tipo": "curtida", "usuario": usuario_json(&l.user),
            "quantidade": l.count, "total_da_live": l.total_likes,
        }),
        Event::Join(j) => json!({ "tipo": "entrou", "usuario": usuario_json(&j.user) }),
        Event::Follow(s) => json!({ "tipo": "seguiu", "usuario": usuario_json(&s.user) }),
        Event::Share(s) => json!({ "tipo": "compartilhou", "usuario": usuario_json(&s.user) }),
        Event::Social(s) => json!({ "tipo": "social", "usuario": usuario_json(&s.user) }),
        Event::ViewerCount(v) => json!({ "tipo": "espectadores", "agora": v.viewers }),
        Event::StreamPaused => json!({ "tipo": "pausou" }),
        Event::StreamResumed => json!({ "tipo": "voltou" }),
        Event::StreamEnd(r) => json!({ "tipo": "fim_da_live", "motivo": format!("{r:?}") }),
        Event::Reconnecting { attempt } => json!({ "tipo": "reconectando", "tentativa": attempt }),
        Event::Disconnected { reason } => json!({ "tipo": "desconectado", "motivo": reason }),
        // `Raw` e tipos que vierem em versões futuras.
        _ => return None,
    })
}

/// O evento como uma linha legível.
fn evento_texto(ev: &Event) -> Option<String> {
    Some(match ev {
        Event::Connected { room_id } => format!("🔌 conectado (sala {room_id})"),
        Event::Gift(g) => {
            let fase = match g.phase {
                GiftPhase::Single => "",
                GiftPhase::ComboProgress => " [combo]",
                GiftPhase::ComboEnd => " [fim do combo]",
                GiftPhase::ComboTimeout => " [combo expirou]",
            };
            format!(
                "🎁 {} +{} {} (total {}){fase} 💎{}",
                g.user.unique_id,
                g.delta,
                g.gift.name,
                g.total,
                g.diamonds_delta()
            )
        }
        Event::Chat(c) => format!("💬 {}: {}", c.user.unique_id, c.comment),
        Event::Like(l) => format!(
            "❤️  {} curtiu +{} (live: {})",
            l.user.unique_id, l.count, l.total_likes
        ),
        Event::Join(j) => format!("👋 {} entrou", j.user.unique_id),
        Event::Follow(s) => format!("➕ {} seguiu", s.user.unique_id),
        Event::Share(s) => format!("🔗 {} compartilhou", s.user.unique_id),
        Event::Social(s) => format!("✨ {}", s.user.unique_id),
        Event::ViewerCount(v) => format!("👀 {} assistindo", v.viewers),
        Event::StreamPaused => "⏸  live pausada".into(),
        Event::StreamResumed => "▶  live retomada".into(),
        Event::StreamEnd(r) => format!("🏁 a live acabou ({r:?})"),
        Event::Reconnecting { attempt } => format!("… reconectando (tentativa {attempt})"),
        Event::Disconnected { reason } => format!("desconectado: {reason}"),
        // `Raw` e tipos que vierem em versões futuras.
        _ => return None,
    })
}

async fn rodar(op: Opcoes) -> faisca::Result<()> {
    let mut builder = LiveClient::builder(&op.usuario).emit_history(op.historico);
    if op.presentes {
        // As outras mensagens nem são decodificadas. Avisos da sala (fim da
        // live, pausa) continuam chegando.
        builder = builder.filter(EventFilter {
            gifts: true,
            ..EventFilter::NONE
        });
    }
    if let Some(n) = op.reconexoes {
        builder = builder.max_reconnects(n);
    }
    builder = match op.modo {
        Modo::Nativo => builder.native(),
        Modo::Navegador => builder.browser_options(BrowserOptions {
            headless: !op.janela,
            profile: op.perfil.map(Into::into),
            ..Default::default()
        }),
        Modo::Euler => match op.chave {
            Some(k) => builder.api_key(k),
            None => builder,
        },
    };

    let mut live = builder.build()?.connect().await?;
    if !op.json {
        eprintln!("⚡ conectado na live de {} (Ctrl+C para sair)", op.usuario);
    }

    let mut saida = std::io::stdout().lock();
    while let Some(ev) = live.recv().await {
        let linha = if op.json {
            evento_json(&ev).map(|v| v.to_string())
        } else {
            evento_texto(&ev)
        };
        if let Some(linha) = linha {
            // Saída fechada (ex.: `| head`): encerra sem erro.
            if writeln!(saida, "{linha}")
                .and_then(|_| saida.flush())
                .is_err()
            {
                break;
            }
        }
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let opcoes = match ler_argumentos(std::env::args().skip(1)) {
        Ok(Some(op)) => op,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("erro: {e}");
            return ExitCode::from(2);
        }
    };
    let usuario = opcoes.usuario.clone();
    tokio::select! {
        r = rodar(opcoes) => match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(faisca::Error::UserOffline) => {
                eprintln!("{usuario} não está ao vivo agora");
                ExitCode::FAILURE
            }
            Err(e) => {
                eprintln!("erro: {e}");
                ExitCode::FAILURE
            }
        },
        _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ler(args: &[&str]) -> Result<Option<Opcoes>, String> {
        ler_argumentos(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn padrao_e_nativo_em_texto() {
        let op = ler(&["@fulano"]).unwrap().unwrap();
        assert_eq!(op.usuario, "@fulano");
        assert_eq!(op.modo, Modo::Nativo);
        assert!(!op.json);
        assert!(!op.presentes);
    }

    #[test]
    fn so_presentes() {
        let op = ler(&["fulano", "--presentes"]).unwrap().unwrap();
        assert!(op.presentes);
        assert_eq!(op.modo, Modo::Nativo);
    }

    #[test]
    fn opcoes_do_navegador() {
        let op = ler(&["fulano", "--navegador", "--perfil", "C:/p", "--json"])
            .unwrap()
            .unwrap();
        assert_eq!(op.modo, Modo::Navegador);
        assert_eq!(op.perfil.as_deref(), Some("C:/p"));
        assert!(op.json);
    }

    #[test]
    fn erros_claros() {
        assert!(ler(&[]).unwrap_err().contains("faltou o usuário"));
        assert!(ler(&["a", "--xyz"]).unwrap_err().contains("desconhecida"));
        assert!(ler(&["a", "--perfil"])
            .unwrap_err()
            .contains("precisa de um valor"));
        assert!(ler(&["a", "--perfil", "p"])
            .unwrap_err()
            .contains("--navegador"));
        assert!(ler(&["a", "--reconexoes", "x"])
            .unwrap_err()
            .contains("número"));
    }
}
