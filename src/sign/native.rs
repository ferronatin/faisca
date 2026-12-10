//! Assinador nativo: descobre a sala, monta a chamada `webcast/im/fetch`
//! com `X-Bogus` (e, se quiser, `X-Gnarly`) e devolve o primeiro lote de
//! mensagens — sem servidor de assinatura no meio.
//!
//! Duas peças de estado importam: os cookies (`ttwid`, `msToken`) que o
//! `tiktok.com` entrega na primeira visita, reaproveitados por alguns minutos,
//! e o par user agent + assinatura, que precisa ser coerente: o TikTok
//! recalcula o token com o UA do cabeçalho e recusa se não bater.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::Mutex;

use super::xbogus::{x_bogus, XBogusConfig};
use super::xgnarly::{x_gnarly, XGnarlyConfig};
use super::{json_message, SignFuture, SignRequest, SignedConnection, Signer};
use crate::error::{Error, Result};
use crate::frame::decode_fetch_result;

/// Página de onde saem os cookies de visitante.
const HOME: &str = "https://www.tiktok.com/";
/// Endpoint que entrega o lote inicial e o endereço do WebSocket.
const FETCH: &str = "https://webcast.tiktok.com/webcast/im/fetch/";

const MS_TOKEN_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-";

/// Ajustes do assinador nativo.
#[derive(Debug, Clone)]
pub struct NativeConfig {
    /// Quanto tempo os cookies de visitante valem antes de serem renovados.
    pub cookie_ttl: Duration,
    /// Manda também `X-Gnarly` na URL (o site manda desde a versão 5 do SDK).
    pub x_gnarly: bool,
    pub x_bogus: XBogusConfig,
    pub gnarly: XGnarlyConfig,
}

impl Default for NativeConfig {
    fn default() -> Self {
        Self {
            cookie_ttl: Duration::from_secs(30 * 60),
            x_gnarly: false,
            x_bogus: XBogusConfig::default(),
            gnarly: XGnarlyConfig::default(),
        }
    }
}

#[derive(Debug)]
struct Session {
    cookies: String,
    obtained: Instant,
}

/// Assina as conexões sozinho, com X-Bogus/X-Gnarly gerados localmente.
///
/// ```no_run
/// # #[cfg(feature = "native")]
/// # async fn exemplo() -> faisca::Result<()> {
/// use faisca::LiveClient;
///
/// let mut live = LiveClient::builder("usuario").native().build()?.connect().await?;
/// # let _ = &mut live;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone)]
pub struct NativeSigner {
    http: reqwest::Client,
    config: Arc<NativeConfig>,
    session: Arc<Mutex<Option<Session>>>,
}

impl Default for NativeSigner {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeSigner {
    pub fn new() -> Self {
        Self::with_config(NativeConfig::default())
    }

    pub fn with_config(config: NativeConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .gzip(true)
            .build()
            .expect("configuração estática do reqwest");
        Self {
            http,
            config: Arc::new(config),
            session: Arc::new(Mutex::new(None)),
        }
    }

    /// Configuração em uso.
    pub fn config(&self) -> &NativeConfig {
        &self.config
    }

    /// Cookies de visitante, renovados quando vencem.
    ///
    /// Serve também de teste de acesso: se isto falhar, o TikTok está
    /// bloqueando o IP ou exigindo captcha antes mesmo da assinatura.
    pub async fn visitor_cookies(&self, user_agent: &str) -> Result<String> {
        let mut guard = self.session.lock().await;
        if let Some(session) = guard.as_ref() {
            if session.obtained.elapsed() < self.config.cookie_ttl {
                return Ok(session.cookies.clone());
            }
        }

        let response = self
            .http
            .get(HOME)
            .header("User-Agent", user_agent)
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await?;

        let mut pairs = header_cookies(response.headers());
        if !pairs.iter().any(|(name, _)| name == "ttwid") {
            // Alguns IPs recebem a página sem cookies; o registro de ttwid
            // devolve o mesmo cookie por outro caminho.
            pairs.extend(self.register_ttwid(user_agent).await?);
        }
        if !pairs.iter().any(|(name, _)| name == "ttwid") {
            return Err(Error::Sign(
                "o TikTok não devolveu o cookie ttwid (bloqueio ou captcha?)".into(),
            ));
        }
        if !pairs.iter().any(|(name, _)| name == "msToken") {
            pairs.push(("msToken".into(), ms_token()));
        }

        let header = cookie_header(&pairs);
        *guard = Some(Session {
            cookies: header.clone(),
            obtained: Instant::now(),
        });
        Ok(header)
    }

    /// Pede um `ttwid` ao registro da ByteDance (mesmo cookie, outro caminho).
    async fn register_ttwid(&self, user_agent: &str) -> Result<Vec<(String, String)>> {
        const REGISTER: &str = "https://ttwid.bytedance.com/ttwid/union/register/";
        const BODY: &str = concat!(
            r#"{"region":"cn","aid":1768,"needFid":false,"service":"www.tiktok.com","#,
            r#""migrate_info":{"ticket":"","source":"node"},"cbUrlProtocol":"https","union":true}"#
        );
        let response = self
            .http
            .post(REGISTER)
            .header("User-Agent", user_agent)
            .header("Content-Type", "application/json")
            .body(BODY)
            .send()
            .await?;
        Ok(header_cookies(response.headers()))
    }

    async fn sign_impl(&self, req: SignRequest<'_>) -> Result<SignedConnection> {
        let user_agent = req.user_agent;
        let room_id = match req.room_id {
            Some(id) => id,
            None => crate::room::fetch_room_info(req.unique_id, user_agent)
                .await?
                .room_id,
        };
        let cookies = self.visitor_cookies(user_agent).await?;

        let mut query = fetch_query(room_id, req.cursor.unwrap_or(""));
        if self.config.x_gnarly {
            let token = x_gnarly(&query, "", user_agent, &self.config.gnarly);
            query.push_str("&X-Gnarly=");
            query.push_str(&token);
        }
        let token = x_bogus(&query, user_agent, &self.config.x_bogus);
        let url = format!("{FETCH}?{query}&X-Bogus={token}");

        let response = self
            .http
            .get(&url)
            .header("User-Agent", user_agent)
            .header("Cookie", &cookies)
            .header("Referer", HOME)
            .header("Accept", "application/protobuf,application/json")
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await?;

        let status = response.status().as_u16();
        let body: Bytes = response.bytes().await?;
        if status != 200 {
            return Err(Error::Sign(format!("status {status}: {}", json_message(&body))));
        }
        if body.first() == Some(&b'{') {
            return Err(Error::Sign(json_message(&body)));
        }

        let fetch_result = decode_fetch_result(body)?;
        if fetch_result.push_server.is_empty() {
            return Err(Error::InvalidResponse(
                "lote inicial sem push_server (assinatura recusada?)".into(),
            ));
        }
        Ok(SignedConnection {
            fetch_result,
            cookies: super::anonymous_cookie_header(&cookies),
            room_id,
        })
    }
}

impl Signer for NativeSigner {
    fn sign<'a>(&'a self, req: SignRequest<'a>) -> SignFuture<'a> {
        Box::pin(self.sign_impl(req))
    }
}

/// Junta os cookies de todos os cabeçalhos `Set-Cookie`, sem duplicar nome.
fn header_cookies(headers: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for value in headers.get_all("set-cookie") {
        let Ok(text) = value.to_str() else { continue };
        for (name, value) in super::parse_cookies(text) {
            match pairs.iter_mut().find(|(n, _)| *n == name) {
                Some(slot) => slot.1 = value,
                None => pairs.push((name, value)),
            }
        }
    }
    pairs
}

fn cookie_header(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Parâmetros da chamada `webcast/im/fetch`, na ordem em que são assinados.
fn fetch_query(room_id: u64, cursor: &str) -> String {
    let rtt = format!("{:.3}", 100.0 + fastrand::f64() * 100.0);
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in [
        ("aid", "1988"),
        ("app_language", "en"),
        ("app_name", "tiktok_web"),
        ("browser_language", "en-US"),
        ("browser_name", "Mozilla"),
        ("browser_online", "true"),
        ("browser_platform", "Win32"),
        ("browser_version", "5.0 (Windows)"),
        ("channel", "tiktok_web"),
        ("cookie_enabled", "true"),
        ("cursor", cursor),
        ("device_platform", "web"),
        ("did_rule", "3"),
        ("fetch_rule", "1"),
        ("identity", "audience"),
        ("internal_ext", "0"),
        ("last_rtt", &rtt),
        ("live_id", "12"),
        ("resp_content_type", "protobuf"),
        ("screen_height", "1080"),
        ("screen_width", "1920"),
        ("tz_name", "Europe/Berlin"),
        ("version_code", "270000"),
        ("webcast_language", "en"),
    ] {
        query.append_pair(key, value);
    }
    query.append_pair("room_id", &room_id.to_string());
    query.finish()
}

/// `msToken` no formato do site: 107 caracteres base64url.
fn ms_token() -> String {
    let mut token = String::with_capacity(107);
    for _ in 0..107 {
        token.push(MS_TOKEN_ALPHABET[fastrand::usize(..MS_TOKEN_ALPHABET.len())] as char);
    }
    token
}

#[cfg(test)]
mod tests {
    use super::*;

    const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

    #[test]
    fn query_tem_os_campos_obrigatorios() {
        let query = fetch_query(735, "");
        for field in [
            "aid=1988",
            "app_name=tiktok_web",
            "resp_content_type=protobuf",
            "room_id=735",
            "cursor=",
        ] {
            assert!(query.contains(field), "faltou {field} em {query}");
        }
    }

    #[test]
    fn ms_token_tem_tamanho_do_site() {
        let token = ms_token();
        assert_eq!(token.len(), 107);
        assert!(token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    }

    #[test]
    fn cookies_do_cabecalho_nao_duplicam() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.append(
            "set-cookie",
            "ttwid=abc; Path=/; Domain=.tiktok.com; HttpOnly".parse().unwrap(),
        );
        headers.append("set-cookie", "msToken=xyz; Path=/".parse().unwrap());
        headers.append("set-cookie", "ttwid=def; Path=/".parse().unwrap());

        let pairs = header_cookies(&headers);
        assert_eq!(cookie_header(&pairs), "ttwid=def; msToken=xyz");
    }

    #[tokio::test]
    #[ignore = "acessa a rede"]
    async fn cookies_de_visitante_de_verdade() {
        let signer = NativeSigner::new();
        let cookies = signer.visitor_cookies(UA).await.unwrap();
        assert!(cookies.contains("ttwid="), "cookies: {cookies}");
    }
}
