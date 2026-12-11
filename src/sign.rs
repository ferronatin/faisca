//! Assinatura da conexão.
//!
//! O TikTok exige uma requisição assinada para liberar o endereço do
//! WebSocket da live. A assinatura hoje é feita com `X-Gnarly` (o `X-Bogus`
//! continua indo na URL, mas só como o literal `1`: não é mais validado).
//! Há dois caminhos:
//!
//! - [`EulerSigner`] (padrão): delega a assinatura ao
//!   [Euler Stream](https://www.eulerstream.com), que tem plano gratuito.
//! - [`NativeSigner`] (feature `native`): gera os tokens localmente, sem
//!   serviço externo.
//!
//! ## Como o modo nativo funciona
//!
//! A Faísca pega um `ttwid` de visitante em `tiktok.com`, monta a chamada
//! `webcast/im/fetch` e a assina com `X-Gnarly` (o `X-Bogus` vai como o
//! literal `1`, igual ao site). Um detalhe importa: o pedido precisa ir com
//! `identity=anchor`; com `audience` o TikTok aceita a assinatura e responde
//! `200` sem corpo. É esse lote que traz o endereço do WebSocket e as
//! primeiras mensagens.
//!
//! Se um dia o servidor mudar de ideia, [`NativeConfig::identity`] permite
//! trocar o valor sem mexer no código.
//!
//! Na reconexão o pedido leva o `cursor` da última mensagem. O TikTok
//! responde só com o que chegou desde então, sem o endereço do WebSocket;
//! o [`NativeSigner`] completa com um segundo pedido, como o de uma conexão
//! nova, e entrega os dois lotes juntos.
//!
//! Qualquer um dos dois cabe atrás do trait [`Signer`], então dá para plugar
//! o seu próprio.

use std::future::Future;

#[cfg(feature = "native")]
mod crypto;
#[cfg(feature = "native")]
mod native;
#[cfg(feature = "native")]
mod xbogus;
#[cfg(feature = "native")]
mod xgnarly;

#[cfg(feature = "native")]
pub use native::{NativeConfig, NativeSigner};
use std::pin::Pin;
use std::time::Duration;
#[cfg(feature = "native")]
pub use xbogus::{x_bogus, x_bogus_with_body, XBogusConfig};
#[cfg(feature = "native")]
pub use xgnarly::{x_gnarly, GnarlyVersion, XGnarlyConfig};

use bytes::Bytes;

use crate::error::{Error, Result};
use crate::frame::decode_fetch_result;
use crate::proto::ProtoMessageFetchResult;

/// O que é preciso para assinar.
#[derive(Debug, Clone, Copy)]
pub struct SignRequest<'a> {
    pub unique_id: &'a str,
    /// Se já souber a sala (ex.: numa reconexão), pula a busca pelo usuário.
    pub room_id: Option<u64>,
    /// Cursor para continuar de onde parou (reconexão).
    pub cursor: Option<&'a str>,
    pub user_agent: &'a str,
}

/// Resultado da assinatura.
#[derive(Debug, Clone)]
pub struct SignedConnection {
    /// Primeiro lote de mensagens, com `push_server`, `cursor` e `internal_ext`.
    pub fetch_result: ProtoMessageFetchResult,
    /// Cabeçalho `Cookie` para o WebSocket.
    pub cookies: String,
    pub room_id: u64,
}

/// Future devolvida por [`Signer::sign`].
pub type SignFuture<'a> = Pin<Box<dyn Future<Output = Result<SignedConnection>> + Send + 'a>>;

/// Qualquer coisa capaz de assinar uma conexão.
pub trait Signer: Send + Sync + std::fmt::Debug {
    fn sign<'a>(&'a self, req: SignRequest<'a>) -> SignFuture<'a>;
}

/// Servidor de assinatura do Euler Stream.
#[derive(Debug, Clone)]
pub struct EulerSigner {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    client_name: String,
}

impl EulerSigner {
    pub const DEFAULT_URL: &'static str = "https://api.eulerstream.com";

    /// `api_key` é opcional, mas sem ela o limite de conexões é bem baixo.
    pub fn new(api_key: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("faisca/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("configuração estática do reqwest");
        Self {
            http,
            base_url: Self::DEFAULT_URL.into(),
            api_key,
            client_name: "faisca".into(),
        }
    }

    /// Usa outro servidor compatível (ou um seu).
    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into().trim_end_matches('/').to_owned();
        self
    }

    /// Identificador da biblioteca enviado ao servidor (`client=`).
    pub fn with_client_name(mut self, name: impl Into<String>) -> Self {
        self.client_name = name.into();
        self
    }

    async fn sign_impl(&self, req: SignRequest<'_>) -> Result<SignedConnection> {
        let url = match req.room_id {
            Some(id) => format!("{}/webcast/rooms/{}/connect", self.base_url, id),
            None => format!(
                "{}/webcast/anchors/{}/connect",
                self.base_url,
                urlencode(req.unique_id)
            ),
        };
        let mut query: Vec<(&str, &str)> = vec![
            ("client", &self.client_name),
            ("user_agent", req.user_agent),
            ("client_enter", "true"),
            ("platform", "web"),
        ];
        if let Some(c) = req.cursor.filter(|c| !c.is_empty()) {
            query.push(("cursor", c));
        }
        let mut rb = self
            .http
            .get(url)
            .query(&query)
            .header("Accept", "application/protobuf,application/json");
        if let Some(k) = &self.api_key {
            rb = rb.header("x-api-key", k);
        }
        let resp = rb.send().await?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let body: Bytes = resp.bytes().await?;
        let text = || json_message(&body);

        match status {
            200 => {}
            429 => return Err(Error::RateLimited(text())),
            402 => return Err(Error::Sign(format!("recurso pago: {}", text()))),
            404 => return Err(Error::UserOffline),
            _ => return Err(Error::Sign(format!("status {status}: {}", text()))),
        }

        let header = |n: &str| {
            headers
                .get(n)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let raw_cookie = header("x-set-tt-cookie").ok_or_else(|| {
            let hint = header("handshake-msg").unwrap_or_default();
            Error::Sign(format!("o servidor não devolveu cookies {hint}"))
        })?;
        let fetch_result = decode_fetch_result(body)?;
        let room_id = header("x-room-id")
            .and_then(|r| r.parse().ok())
            .or(req.room_id)
            .ok_or_else(|| Error::InvalidResponse("sem room id na resposta".into()))?;

        Ok(SignedConnection {
            fetch_result,
            cookies: anonymous_cookie_header(&raw_cookie),
            room_id,
        })
    }
}

impl Signer for EulerSigner {
    fn sign<'a>(&'a self, req: SignRequest<'a>) -> SignFuture<'a> {
        Box::pin(self.sign_impl(req))
    }
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Tenta extrair `message` de um corpo JSON; senão devolve o texto (curto).
fn json_message(body: &[u8]) -> String {
    let s = String::from_utf8_lossy(body);
    if let Some(i) = s.find("\"message\"") {
        let rest = &s[i + 9..];
        if let Some(start) = rest.find('"') {
            let rest = &rest[start + 1..];
            if let Some(end) = rest.find('"') {
                return rest[..end].to_owned();
            }
        }
    }
    s.chars().take(300).collect()
}

const COOKIE_ATTRS: &[&str] = &[
    "expires",
    "path",
    "domain",
    "max-age",
    "samesite",
    "priority",
    "secure",
    "httponly",
    "partitioned",
];
const SESSION_COOKIES: &[&str] = &[
    "sessionid",
    "sessionid_ss",
    "sid_tt",
    "sid_guard",
    "tt-target-idc",
];

/// Extrai pares `nome=valor` de um cabeçalho no estilo Set-Cookie (um ou vários
/// cookies, com ou sem atributos), ignorando atributos e datas.
pub fn parse_cookies(header: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in header.split(';') {
        for piece in part.split(", ") {
            let piece = piece.trim();
            let Some((name, value)) = piece.split_once('=') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty()
                || name.contains(' ')
                || COOKIE_ATTRS.contains(&name.to_ascii_lowercase().as_str())
            {
                continue;
            }
            match out.iter_mut().find(|(n, _)| n == name) {
                Some(slot) => slot.1 = value.trim().to_owned(),
                None => out.push((name.to_owned(), value.trim().to_owned())),
            }
        }
    }
    out
}

/// Monta o cabeçalho `Cookie` sem cookies de sessão (conexão anônima).
pub fn anonymous_cookie_header(raw: &str) -> String {
    parse_cookies(raw)
        .into_iter()
        .filter(|(n, _)| !SESSION_COOKIES.contains(&n.as_str()))
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}
