//! Teste de ponta a ponta do modo navegador, sem internet: uma página local
//! abre um WebSocket local que manda frames no formato do TikTok, e a Faísca
//! lê tudo pelo Chrome DevTools, exatamente como faria na live de verdade.
//!
//! Pulado se não houver Chrome instalado.
#![cfg(feature = "browser")]

use std::time::Duration;

use bytes::Bytes;
use faisca::proto::*;
use faisca::{BrowserOptions, Event, GiftPhase, LiveClient};
use futures_util::SinkExt;
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

fn push(messages: Vec<BaseProtoMessage>) -> Vec<u8> {
    let r = ProtoMessageFetchResult {
        messages,
        cursor: "c".into(),
        ..Default::default()
    };
    WebcastPushFrame {
        payload_encoding: "pb".into(),
        payload_type: "msg".into(),
        payload: Bytes::from(r.encode_to_vec()),
        ..Default::default()
    }
    .encode_to_vec()
}

fn gift(msg_id: i64, count: i32, end: bool) -> BaseProtoMessage {
    let g = GiftMessage {
        common: Some(CommonMessageData {
            msg_id,
            room_id: 42,
            ..Default::default()
        }),
        gift_id: 5655,
        repeat_count: count,
        repeat_end: end as i32,
        group_id: 1,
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
        payload: g.encode_to_vec().into(),
        msg_id,
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn modo_navegador_de_ponta_a_ponta() {
    if faisca::browser::find_chrome(None).is_err() {
        eprintln!("sem Chrome instalado: teste pulado");
        return;
    }

    // Servidor WebSocket "do TikTok".
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_port = ws_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (tcp, _) = ws_listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let chat = ChatMessage {
            common: Some(CommonMessageData {
                msg_id: 20,
                ..Default::default()
            }),
            user: Some(User {
                id: 8,
                display_id: "ana".into(),
                ..Default::default()
            }),
            content: "oi do navegador".into(),
            ..Default::default()
        };
        let end = ControlMessage {
            action: control_action::STREAM_ENDED,
            ..Default::default()
        };
        let frames = vec![
            push(vec![gift(1, 1, false)]),
            push(vec![gift(2, 3, false), gift(2, 3, false)]), // duplicata no mesmo lote
            push(vec![gift(3, 3, true)]),
            push(vec![BaseProtoMessage {
                method: "WebcastChatMessage".into(),
                payload: chat.encode_to_vec().into(),
                msg_id: 20,
                ..Default::default()
            }]),
            push(vec![BaseProtoMessage {
                method: "WebcastControlMessage".into(),
                payload: end.encode_to_vec().into(),
                msg_id: 30,
                ..Default::default()
            }]),
        ];
        for f in frames {
            ws.send(WsMessage::Binary(f.into())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    });

    // Página "da live" que abre o WebSocket, como o site faz.
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_port = http.local_addr().unwrap().port();
    let html = format!(
        "<html><body><script>const s = new WebSocket('ws://127.0.0.1:{ws_port}/webcast/im/ws_proxy/?room_id=42'); \
         s.binaryType = 'arraybuffer';</script></body></html>"
    );
    tokio::spawn(async move {
        loop {
            let (mut tcp, _) = http.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tcp.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            );
            let _ = tcp.write_all(resp.as_bytes()).await;
        }
    });

    let opts = BrowserOptions {
        page_url: Some(format!("http://127.0.0.1:{http_port}/")),
        ..Default::default()
    };
    let client = LiveClient::builder("teste")
        .room_id(42)
        .browser_options(opts)
        .build()
        .unwrap();
    let mut live = tokio::time::timeout(Duration::from_secs(60), client.connect())
        .await
        .expect("timeout")
        .expect("conectar");
    assert_eq!(live.room_id(), 42);

    let mut events = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(30), live.recv()).await {
        let done = matches!(ev, Event::Disconnected { .. });
        events.push(ev);
        if done {
            break;
        }
    }
    let gifts: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let Event::Gift(g) = e {
                Some(g)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(gifts.iter().map(|g| g.delta).sum::<u32>(), 3, "{events:#?}");
    assert_eq!(gifts.last().unwrap().phase, GiftPhase::ComboEnd);
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Chat(c) if c.comment == "oi do navegador")));
    assert!(events.iter().any(|e| matches!(e, Event::StreamEnd(_))));
    assert!(matches!(events.last(), Some(Event::Disconnected { .. })));
}
