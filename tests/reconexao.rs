//! Reconexão de ponta a ponta, sem internet: um assinador falso entrega o
//! lote inicial apontando para um WebSocket local, o servidor derruba a
//! conexão no meio de um combo, a rede "cai" na primeira tentativa de voltar
//! e, na segunda, o assinador recebe o cursor de onde a conexão parou.
//!
//! O que se confere:
//! - o `cursor` passado ao assinador na reconexão é o último que chegou pelo
//!   WebSocket (é assim que o `im/fetch` retoma do ponto certo);
//! - mensagens repetidas depois da volta (o TikTok reenvia parte do lote)
//!   não viram eventos duplicados;
//! - o combo aberto antes da queda termina com a contagem exata.
#![cfg(feature = "client")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use faisca::proto::*;
use faisca::sign::{SignFuture, SignRequest};
use faisca::{Error, Event, GiftPhase, LiveClient, SignedConnection, Signer};
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const ROOM: u64 = 42;

fn chat(msg_id: i64, texto: &str) -> BaseProtoMessage {
    let c = ChatMessage {
        common: Some(CommonMessageData {
            msg_id,
            room_id: ROOM as i64,
            ..Default::default()
        }),
        user: Some(User {
            id: 1,
            display_id: "ana".into(),
            ..Default::default()
        }),
        content: texto.into(),
        ..Default::default()
    };
    BaseProtoMessage {
        method: "WebcastChatMessage".into(),
        payload: Bytes::from(c.encode_to_vec()),
        msg_id,
        ..Default::default()
    }
}

fn gift(msg_id: i64, count: i32, end: bool) -> BaseProtoMessage {
    let g = GiftMessage {
        common: Some(CommonMessageData {
            msg_id,
            room_id: ROOM as i64,
            ..Default::default()
        }),
        gift_id: 5655,
        repeat_count: count,
        repeat_end: end as i32,
        group_id: 9,
        user: Some(User {
            id: 7,
            display_id: "fulano".into(),
            ..Default::default()
        }),
        gift: Some(Gift {
            id: 5655,
            name: "Rose".into(),
            diamond_count: 1,
            r#type: 1,
            ..Default::default()
        }),
        ..Default::default()
    };
    BaseProtoMessage {
        method: "WebcastGiftMessage".into(),
        payload: Bytes::from(g.encode_to_vec()),
        msg_id,
        ..Default::default()
    }
}

fn lote(
    cursor: &str,
    messages: Vec<BaseProtoMessage>,
    push_server: &str,
) -> ProtoMessageFetchResult {
    ProtoMessageFetchResult {
        messages,
        cursor: cursor.into(),
        internal_ext: format!("ext-{cursor}"),
        push_server: push_server.into(),
        ..Default::default()
    }
}

fn frame(cursor: &str, messages: Vec<BaseProtoMessage>) -> Vec<u8> {
    WebcastPushFrame {
        log_id: 1,
        payload_encoding: "pb".into(),
        payload_type: "msg".into(),
        payload: Bytes::from(lote(cursor, messages, "").encode_to_vec()),
        ..Default::default()
    }
    .encode_to_vec()
}

/// Assinador que lembra os cursores recebidos e simula uma queda de rede
/// na primeira tentativa de reconexão.
#[derive(Debug)]
struct AssinadorFalso {
    push_server: String,
    cursores: Mutex<Vec<Option<String>>>,
}

impl AssinadorFalso {
    async fn assinar(&self, req: SignRequest<'_>) -> faisca::Result<SignedConnection> {
        let chamada = {
            let mut c = self.cursores.lock().unwrap();
            c.push(req.cursor.map(str::to_owned));
            c.len()
        };
        let fetch_result = match chamada {
            // Conexão inicial: um chat e o começo de um combo.
            1 => lote(
                "c-0",
                vec![chat(1, "oi"), gift(10, 1, false)],
                &self.push_server,
            ),
            // Primeira tentativa de voltar: a rede ainda está fora.
            2 => return Err(Error::Sign("rede fora do ar (simulado)".into())),
            // O `im/fetch` com cursor devolve parte do que já tinha chegado.
            _ => lote(
                "c-2",
                vec![chat(2, "tudo bem?"), gift(11, 3, false)],
                &self.push_server,
            ),
        };
        Ok(SignedConnection {
            fetch_result,
            cookies: "ttwid=teste".into(),
            room_id: req.room_id.unwrap_or(ROOM),
        })
    }
}

impl Signer for AssinadorFalso {
    fn sign<'a>(&'a self, req: SignRequest<'a>) -> SignFuture<'a> {
        Box::pin(self.assinar(req))
    }
}

/// WebSocket que imita o `push_server`: a primeira conexão cai no meio do
/// combo; a segunda repete mensagens já entregues e fecha o combo.
async fn servidor(listener: TcpListener) {
    let mut conexao = 0;
    while let Ok((tcp, _)) = listener.accept().await {
        conexao += 1;
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        // Primeiro frame do cliente: entrada na sala.
        let entrada = ws.next().await.unwrap().unwrap().into_data();
        let entrada = WebcastPushFrame::decode(entrada).unwrap();
        assert_eq!(entrada.payload_type, "im_enter_room");

        let frames = if conexao == 1 {
            vec![frame("c-1", vec![chat(2, "tudo bem?"), gift(11, 3, false)])]
        } else {
            vec![
                // Repetidos: já vieram antes da queda e no lote da reconexão.
                frame(
                    "c-3",
                    vec![chat(1, "oi"), chat(2, "tudo bem?"), gift(11, 3, false)],
                ),
                // Novos.
                frame("c-4", vec![chat(3, "voltei"), gift(12, 5, true)]),
            ]
        };
        for f in frames {
            ws.send(WsMessage::Binary(f.into())).await.unwrap();
        }
        if conexao == 1 {
            // Queda brusca: some sem frame de fechamento. Antes, dá tempo de o
            // cliente ler o frame: no Windows, fechar o socket com dados ainda
            // não lidos do outro lado descarta esses dados (RST), e o cursor
            // `c-1` nunca chegaria.
            ws.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
            drop(ws);
        } else {
            // Mantém aberta até o cliente ir embora.
            while let Some(Ok(_)) = ws.next().await {}
        }
    }
}

#[tokio::test]
async fn reconexao_retoma_do_cursor_sem_duplicar() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let push_server = format!(
        "ws://{}/webcast/im/push/v2/",
        listener.local_addr().unwrap()
    );
    tokio::spawn(servidor(listener));

    let assinador = Arc::new(AssinadorFalso {
        push_server,
        cursores: Mutex::new(Vec::new()),
    });
    let mut live = LiveClient::builder("teste")
        .room_id(ROOM)
        .signer(assinador.clone())
        .max_reconnects(3)
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .connect()
        .await
        .unwrap();

    let mut chats = Vec::new();
    let mut conexoes = 0;
    let mut tentativas = Vec::new();
    let mut fim_do_combo = None;
    let mut soma_dos_deltas = 0;
    let resultado = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(ev) = live.recv().await {
            match ev {
                Event::Connected { .. } => conexoes += 1,
                Event::Reconnecting { attempt } => tentativas.push(attempt),
                Event::Chat(c) => chats.push(c.comment),
                Event::Gift(g) => {
                    soma_dos_deltas += g.delta;
                    if g.phase != GiftPhase::ComboEnd {
                        continue;
                    }
                    fim_do_combo = Some(g.total);
                    if chats.len() >= 3 {
                        break;
                    }
                }
                Event::Disconnected { reason } => panic!("desconectou: {reason}"),
                _ => {}
            }
        }
    })
    .await;
    resultado.expect("a reconexão não terminou a tempo");
    live.close().await;

    assert_eq!(
        chats,
        ["oi", "tudo bem?", "voltei"],
        "chat duplicado ou perdido"
    );
    assert_eq!(
        fim_do_combo,
        Some(5),
        "o combo deve fechar com 5, sem contar em dobro"
    );
    assert_eq!(
        soma_dos_deltas, 5,
        "a soma dos deltas é o total de presentes"
    );
    assert_eq!(conexoes, 2, "uma conexão inicial e uma reconexão");
    assert_eq!(
        tentativas,
        [1, 2],
        "a primeira tentativa falha, a segunda volta"
    );

    let cursores = assinador.cursores.lock().unwrap().clone();
    assert_eq!(
        cursores,
        [None, Some("c-1".to_owned()), Some("c-1".to_owned())],
        "a reconexão deve pedir o lote a partir do último cursor do WebSocket"
    );
}
