//! Assinador nativo: descobre a sala, monta a chamada `webcast/im/fetch`
//! com `X-Gnarly` (e o `X-Bogus` literal) e devolve o primeiro lote de
//! mensagens — sem servidor de assinatura no meio.
//!
//! Duas peças de estado importam: os cookies (`ttwid`) que o `tiktok.com`
//! entrega na primeira visita, reaproveitados por alguns minutos, e o par
//! user agent + assinatura, que precisa ser coerente: o TikTok recalcula o
//! token com o UA do cabeçalho e recusa se não bater.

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

/// Ajustes do assinador nativo.
#[derive(Debug, Clone)]
pub struct NativeConfig {
    /// Quanto tempo os cookies de visitante valem antes de serem renovados.
    pub cookie_ttl: Duration,
    /// Manda também `X-Gnarly` na URL (o site manda desde a versão 5 do SDK).
    pub x_gnarly: bool,
    /// Cookies de uma sessão do `tiktok.com`, no formato `a=1; b=2`.
    ///
    /// Opcional: por padrão a Faísca pega só o `ttwid` de visitante, o que já
    /// basta para assinar e receber o lote. Informe cookies aqui para
    /// reaproveitar uma sessão existente (por exemplo, a de um navegador
    /// aberto no site).
    pub cookies: Option<String>,
    /// Identidade pedida em `identity=` no `im/fetch`.
    ///
    /// O valor que entrega o lote inicial hoje é `anchor` (e é o padrão). Com
    /// `audience` o mesmo pedido costuma voltar `403` ou `200` sem corpo. Se o
    /// valor configurado falhar, a Faísca tenta o outro uma vez antes de
    /// desistir, então este campo serve mais para acompanhar mudanças do que
    /// para ajuste manual.
    pub identity: String,
    pub x_bogus: XBogusConfig,
    pub gnarly: XGnarlyConfig,
}

impl NativeConfig {
    /// Usa os cookies de uma sessão real (veja [`NativeConfig::cookies`]).
    pub fn with_cookies(mut self, cookies: impl Into<String>) -> Self {
        self.cookies = Some(cookies.into());
        self
    }
}

impl Default for NativeConfig {
    fn default() -> Self {
        Self {
            cookie_ttl: Duration::from_secs(30 * 60),
            // Desde a versão 5 o site só assina com X-Gnarly.
            x_gnarly: true,
            cookies: None,
            identity: "anchor".into(),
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
    ///
    /// Se [`NativeConfig::cookies`] estiver preenchido, é ele que vale — e
    /// nada é buscado na rede.
    pub async fn visitor_cookies(&self, user_agent: &str) -> Result<String> {
        if let Some(cookies) = &self.config.cookies {
            return Ok(cookies.clone());
        }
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

    /// Uma chamada ao `im/fetch`: devolve o status e o corpo crus.
    async fn fetch_batch(
        &self,
        room_id: u64,
        cursor: &str,
        cookies: &str,
        user_agent: &str,
        identity: &str,
    ) -> Result<(u16, Bytes)> {
        let ms_token = cookie_value(cookies, "msToken").unwrap_or_default();
        let mut query = fetch_query(room_id, cursor, "0", &ms_token, user_agent, identity);
        // No formato atual a assinatura cobre a query *sem* X-Bogus nem
        // X-Gnarly; o X-Bogus vai como o literal "1".
        if self.config.x_gnarly || self.config.gnarly.version.is_current() {
            let token = x_gnarly(&query, "", user_agent, &self.config.gnarly);
            query.push_str("&X-Gnarly=");
            query.push_str(&token);
        }
        let query_bogus = if self.config.gnarly.version.is_current() {
            "1".to_owned()
        } else {
            x_bogus(&query, user_agent, &self.config.x_bogus)
        };
        let url = format!("{FETCH}?{query}&X-Bogus={query_bogus}");

        let response = self
            .http
            .get(&url)
            .header("User-Agent", user_agent)
            .header("Cookie", cookies)
            .header("Referer", "https://www.tiktok.com/")
            .header("Origin", "https://www.tiktok.com")
            .header("Accept", "application/protobuf,application/json")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Sec-Fetch-Site", "same-site")
            .header("Sec-Fetch-Mode", "cors")
            .header("Sec-Fetch-Dest", "empty")
            .send()
            .await?;

        let status = response.status().as_u16();
        Ok((status, response.bytes().await?))
    }

    async fn sign_impl(&self, req: SignRequest<'_>) -> Result<SignedConnection> {
        let user_agent = req.user_agent;
        let room_id = match req.room_id {
            Some(id) => id,
            None => crate::room::fetch_room_info(req.unique_id, user_agent)
                .await?
                .room_id,
        };
        let cursor = req.cursor.filter(|c| !c.is_empty()).unwrap_or("0");
        let mut cookies = self.visitor_cookies(user_agent).await?;

        let (mut status, mut body) = self
            .fetch_batch(room_id, cursor, &cookies, user_agent, &self.config.identity)
            .await?;

        // `ttwid` vencido: descarta o cache e tenta uma vez com cookies novos.
        if status == 403 && self.config.cookies.is_none() {
            *self.session.lock().await = None;
            cookies = self.visitor_cookies(user_agent).await?;
            (status, body) = self
                .fetch_batch(room_id, cursor, &cookies, user_agent, &self.config.identity)
                .await?;
        }

        // O valor de `identity` que entrega o lote pode mudar; se o pedido
        // falhou (403 ou 200 vazio), tenta o outro uma vez antes de desistir.
        let alternativa = outra_identidade(&self.config.identity);
        if status != 200 || body.is_empty() {
            let (s2, b2) = self
                .fetch_batch(room_id, cursor, &cookies, user_agent, alternativa)
                .await?;
            if s2 == 200 && !b2.is_empty() {
                status = s2;
                body = b2;
            }
        }

        if status != 200 {
            return Err(Error::Sign(format!(
                "o TikTok recusou o pedido (status {status}, identity={}): {}",
                self.config.identity,
                json_message(&body)
            )));
        }
        if body.is_empty() {
            return Err(Error::Sign(format!(
                "a assinatura foi aceita, mas o TikTok não devolveu o lote inicial \
                 (identity={} e {alternativa}): a live pode ter saído do ar",
                self.config.identity
            )));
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

/// Valor de `identity` a tentar quando o configurado não devolve o lote.
fn outra_identidade(identity: &str) -> &'static str {
    if identity == "anchor" {
        "audience"
    } else {
        "anchor"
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

/// Valor de um cookie no cabeçalho `Cookie`.
fn cookie_value(cookies: &str, name: &str) -> Option<String> {
    cookies.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

/// Parâmetros da chamada `webcast/im/fetch`, na ordem em que o site assina.
fn fetch_query(
    room_id: u64,
    cursor: &str,
    internal_ext: &str,
    ms_token: &str,
    user_agent: &str,
    identity: &str,
) -> String {
    // O site repete a versão completa do navegador aqui, sem o "Mozilla/".
    let browser_version = user_agent.strip_prefix("Mozilla/").unwrap_or(user_agent);
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in [
        ("version_code", "180800"),
        ("device_platform", "web"),
        ("cookie_enabled", "true"),
        ("screen_width", "1536"),
        ("screen_height", "864"),
        ("browser_language", "pt-BR"),
        ("browser_platform", "Win32"),
        ("browser_name", "Mozilla"),
        ("browser_version", browser_version),
        ("browser_online", "true"),
        ("tz_name", "America/Sao_Paulo"),
        ("ws_direct", "1"),
        ("aid", "1988"),
        ("app_name", "tiktok_web"),
        ("live_id", "12"),
        ("version_code", "270000"),
        ("app_language", "pt-BR"),
        ("client_enter", "1"),
    ] {
        query.append_pair(key, value);
    }
    query.append_pair("room_id", &room_id.to_string());
    for (key, value) in [
        ("identity", identity),
        ("history_comment_count", "6"),
        ("fetch_rule", "1"),
        ("last_rtt", "-1"),
        ("cursor", cursor),
        ("internal_ext", internal_ext),
        ("sup_ws_ds_opt", "1"),
        ("resp_content_type", "protobuf"),
        ("did_rule", "3"),
        ("webcast_language", "pt-BR"),
        ("msToken", ms_token),
    ] {
        query.append_pair(key, value);
    }
    query.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

    #[test]
    fn query_tem_os_campos_obrigatorios() {
        let query = fetch_query(735, "0", "0", "", UA, "anchor");
        for field in [
            "aid=1988",
            "app_name=tiktok_web",
            "resp_content_type=protobuf",
            "room_id=735",
            "cursor=0",
            "internal_ext=0",
            "device_platform=web",
            "identity=anchor",
        ] {
            assert!(query.contains(field), "faltou {field} em {query}");
        }
        // O `version_code` aparece duas vezes, como no site.
        assert_eq!(query.matches("version_code=").count(), 2);
    }

    #[test]
    fn identidade_padrao_e_anchor() {
        assert_eq!(NativeConfig::default().identity, "anchor");
    }

    #[test]
    fn fallback_inverte_a_identidade() {
        assert_eq!(outra_identidade("anchor"), "audience");
        assert_eq!(outra_identidade("audience"), "anchor");
        assert_eq!(outra_identidade("outra"), "anchor");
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

    #[test]
    fn cookies_informados_dispensam_a_rede() {
        let informados = "ttwid=abc; msToken=xyz";
        let signer =
            NativeSigner::with_config(NativeConfig::default().with_cookies(informados));
        assert_eq!(signer.config().cookies.as_deref(), Some(informados));
        // Sem rede: `visitor_cookies` devolve o que foi informado.
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let devolvido = rt.block_on(signer.visitor_cookies(UA)).unwrap();
        assert_eq!(devolvido, informados);
    }

    #[tokio::test]
    #[ignore = "acessa a rede"]
    async fn cookies_de_visitante_de_verdade() {
        let signer = NativeSigner::new();
        let cookies = signer.visitor_cookies(UA).await.unwrap();
        assert!(cookies.contains("ttwid="), "cookies: {cookies}");
    }
}
