//! Autoteste do modo nativo: gera o `X-Gnarly`, chama o `webcast/im/fetch`
//! de uma live pública e conta o que voltou. Não abre o WebSocket.
//!
//! Útil quando o TikTok trocar a versão do SDK: se a assinatura deixar de
//! ser aceita, é aqui que aparece primeiro, com o status e a mensagem do
//! servidor, sem precisar de mais nada rodando.
//!
//! ```bash
//! cargo run --example autoteste --features native -- <usuario>
//! # começando por identity=audience, para ver o fallback e o cache em ação:
//! cargo run --example autoteste --features native -- <usuario> --audience
//! ```
//!
//! O usuário precisa estar transmitindo agora (veja `https://www.tiktok.com/live`).
//! Também lê o usuário da variável `FAISCA_TEST_USER`.
//!
//! O que é conferido:
//! 1. o `ttwid` de visitante chega;
//! 2. o primeiro `im/fetch` assinado devolve lote com `push_server` e `cursor`;
//! 3. a reconexão: um `im/fetch` com o `cursor` do primeiro é aceito e,
//!    junto com um pedido novo, devolve `push_server` e `route_params` para
//!    abrir o WebSocket de novo; o `identity` usado é o que funcionou antes.

use std::collections::{BTreeMap, HashSet};
use std::process::ExitCode;
use std::time::Instant;

use faisca::proto::ProtoMessageFetchResult;
use faisca::sign::SignRequest;
use faisca::{NativeConfig, NativeSigner, Signer};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn resumo(r: &ProtoMessageFetchResult) -> String {
    let mut tipos: BTreeMap<&str, usize> = BTreeMap::new();
    for m in &r.messages {
        let nome = m.method.strip_prefix("Webcast").unwrap_or(&m.method);
        *tipos.entry(nome).or_default() += 1;
    }
    let tipos: Vec<String> = tipos.iter().map(|(k, v)| format!("{k}×{v}")).collect();
    format!("{} mensagens [{}]", r.messages.len(), tipos.join(", "))
}

fn host(url: &str) -> &str {
    url.split("://")
        .nth(1)
        .and_then(|r| r.split('/').next())
        .unwrap_or(url)
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usuario = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .or_else(|| std::env::var("FAISCA_TEST_USER").ok())
        .filter(|u| !u.is_empty());
    let Some(usuario) = usuario else {
        eprintln!("uso: autoteste <usuario> [--audience]  (ou FAISCA_TEST_USER=usuario)");
        return ExitCode::from(2);
    };
    let usuario = usuario.trim_start_matches('@').to_owned();

    let mut config = NativeConfig::default();
    if args.iter().any(|a| a == "--audience") {
        config.identity = "audience".into();
    }
    let signer = NativeSigner::with_config(config);

    // 1. Sala.
    let sala = match faisca::room::fetch_room_info(&usuario, UA).await {
        Ok(info) if info.is_live => info.room_id,
        Ok(_) => {
            eprintln!("✗ @{usuario} não está ao vivo agora");
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("✗ não foi possível achar a sala de @{usuario}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("✓ @{usuario} está ao vivo (sala {sala})");

    // 2. Cookie de visitante.
    match signer.visitor_cookies(UA).await {
        Ok(c) if c.contains("ttwid=") => println!("✓ ttwid de visitante recebido"),
        Ok(c) => println!("? cookies sem ttwid: {c}"),
        Err(e) => {
            eprintln!("✗ falha ao pegar o ttwid: {e}");
            return ExitCode::FAILURE;
        }
    }

    // 3. Primeiro im/fetch (conexão nova).
    println!("  identity inicial: {}", signer.current_identity());
    let inicio = Instant::now();
    let primeiro = signer
        .sign(SignRequest {
            unique_id: &usuario,
            room_id: Some(sala),
            cursor: None,
            user_agent: UA,
        })
        .await;
    let primeiro = match primeiro {
        Ok(p) => p,
        Err(e) => {
            eprintln!("✗ im/fetch recusado: {e}");
            eprintln!("  (se for 403 com identity=anchor, o SDK do TikTok pode ter mudado)");
            return ExitCode::FAILURE;
        }
    };
    let r1 = &primeiro.fetch_result;
    println!(
        "✓ im/fetch aceito em {:?}: {}",
        inicio.elapsed(),
        resumo(r1)
    );
    println!("  push_server: {}", host(&r1.push_server));
    println!("  cursor: {}", r1.cursor);
    println!("  identity que funcionou: {}", signer.current_identity());

    // 4. Segundo im/fetch com o cursor (é o que a reconexão faz).
    let inicio = Instant::now();
    let segundo = signer
        .sign(SignRequest {
            unique_id: &usuario,
            room_id: Some(sala),
            cursor: Some(&r1.cursor),
            user_agent: UA,
        })
        .await;
    let segundo = match segundo {
        Ok(s) => s,
        Err(e) => {
            eprintln!("✗ reconexão recusada: {e}");
            return ExitCode::FAILURE;
        }
    };
    let r2 = &segundo.fetch_result;
    let vistos: HashSet<i64> = r1.messages.iter().map(|m| m.msg_id).collect();
    let repetidas = r2
        .messages
        .iter()
        .filter(|m| vistos.contains(&m.msg_id))
        .count();
    println!(
        "✓ reconexão (cursor + lote novo) aceita em {:?}: {}, {repetidas} já vistas no primeiro lote (o decodificador descarta)",
        inicio.elapsed(),
        resumo(r2)
    );
    println!("  cursor novo: {}", r2.cursor);
    println!("  push_server: {}", host(&r2.push_server));
    println!(
        "  route_params: {}",
        r2.route_params
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("  identity usado: {}", signer.current_identity());
    ExitCode::SUCCESS
}
