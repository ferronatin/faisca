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
use crate::proto::ProtoMessageFetchResult;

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
    /// desistir e passa a usar o que funcionou nas próximas conexões (veja
    /// [`NativeSigner::current_identity`]). Por isso este campo serve mais
    /// para acompanhar mudanças do que para ajuste manual.
    pub identity: String,
    /// Idioma do "navegador" informado ao TikTok (`browser_language`,
    /// `app_language` e `webcast_language`). Padrão: `pt-BR`.
    ///
    /// Não muda quais eventos chegam; só o idioma de textos prontos que o
    /// servidor monta (avisos da sala, por exemplo).
    pub language: String,
    /// Fuso horário informado em `tz_name`. Padrão: `America/Sao_Paulo`.
    pub time_zone: String,
    /// Plataforma informada em `browser_platform` (`Win32`, `MacIntel`,
    /// `Linux x86_64`...). `None` (padrão) deduz do user agent, para que os
    /// dois contem a mesma história.
    pub browser_platform: Option<String>,
    /// Resolução de tela informada (`screen_width` × `screen_height`).
    /// Padrão: 1536 × 864, a mais comum em notebooks com Windows.
    pub screen: (u32, u32),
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
            language: "pt-BR".into(),
            time_zone: "America/Sao_Paulo".into(),
            browser_platform: None,
            screen: (1536, 864),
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
    /// `identity` que funcionou por último. Começa com o configurado e muda
    /// quando o fallback acerta, para que a próxima reconexão não gaste um
    /// pedido recusado antes de chegar ao valor certo.
    identity: Arc<std::sync::Mutex<String>>,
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
            identity: Arc::new(std::sync::Mutex::new(config.identity.clone())),
            config: Arc::new(config),
            session: Arc::new(Mutex::new(None)),
        }
    }

    /// Configuração em uso.
    pub fn config(&self) -> &NativeConfig {
        &self.config
    }

    /// Valor de `identity` que será usado no próximo `im/fetch`.
    ///
    /// Começa igual a [`NativeConfig::identity`]. Se esse valor for recusado
    /// e o outro funcionar, passa a ser o outro: as reconexões seguintes vão
    /// direto no que deu certo. Clones do assinador compartilham esse estado.
    pub fn current_identity(&self) -> String {
        self.identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn remember_identity(&self, identity: &str) {
        let mut atual = self.identity.lock().unwrap_or_else(|e| e.into_inner());
        if *atual != identity {
            identity.clone_into(&mut atual);
        }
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
        // O `msToken` só existe quando o usuário informa cookies de uma sessão
        // (o caminho anônimo não precisa dele); sem ele o campo vai vazio,
        // como o site faz na primeira visita.
        let ms_token = cookie_value(cookies, "msToken").unwrap_or_default();
        let mut query = fetch_query(
            &self.config,
            room_id,
            cursor,
            &ms_token,
            user_agent,
            identity,
        );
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

    /// Um `im/fetch` completo, com as tentativas de recuperação: cookies
    /// novos em `403` e o outro `identity` se o configurado não servir.
    /// Devolve o lote e os cookies usados.
    async fn fetch_result(
        &self,
        room_id: u64,
        cursor: &str,
        user_agent: &str,
    ) -> Result<(ProtoMessageFetchResult, String)> {
        let mut cookies = self.visitor_cookies(user_agent).await?;
        let identity = self.current_identity();

        let (mut status, mut body) = self
            .fetch_batch(room_id, cursor, &cookies, user_agent, &identity)
            .await?;

        // `ttwid` vencido: descarta o cache e tenta uma vez com cookies novos.
        if status == 403 && self.config.cookies.is_none() {
            *self.session.lock().await = None;
            cookies = self.visitor_cookies(user_agent).await?;
            (status, body) = self
                .fetch_batch(room_id, cursor, &cookies, user_agent, &identity)
                .await?;
        }

        // O valor de `identity` que entrega o lote pode mudar; se o pedido
        // falhou (403 ou 200 vazio), tenta o outro uma vez antes de desistir.
        // Se o outro funcionar, ele vira o padrão deste assinador.
        let alternativa = outra_identidade(&identity);
        if status != 200 || body.is_empty() {
            let (s2, b2) = self
                .fetch_batch(room_id, cursor, &cookies, user_agent, alternativa)
                .await?;
            if s2 == 200 && !b2.is_empty() {
                status = s2;
                body = b2;
                self.remember_identity(alternativa);
            }
        }

        if status != 200 {
            return Err(Error::Sign(format!(
                "o TikTok recusou o pedido (status {status}, identity={identity}): {}",
                json_message(&body)
            )));
        }
        if body.is_empty() {
            return Err(Error::Sign(format!(
                "a assinatura foi aceita, mas o TikTok não devolveu o lote inicial \
                 (identity={identity} e {alternativa}): a live pode ter saído do ar"
            )));
        }
        if body.first() == Some(&b'{') {
            return Err(Error::Sign(json_message(&body)));
        }
        Ok((decode_fetch_result(body)?, cookies))
    }

    async fn sign_impl(&self, req: SignRequest<'_>) -> Result<SignedConnection> {
        let user_agent = req.user_agent;
        let room_id = match req.room_id {
            Some(id) => id,
            None => {
                crate::room::fetch_room_info(req.unique_id, user_agent)
                    .await?
                    .room_id
            }
        };
        let cursor = req.cursor.filter(|c| !c.is_empty()).unwrap_or("0");
        let (mut fetch_result, mut cookies) =
            self.fetch_result(room_id, cursor, user_agent).await?;

        // Com `cursor` (reconexão) o TikTok devolve só o que chegou desde
        // aquele ponto — sem `push_server` e sem os `route_params` que vão na
        // URL do WebSocket. Um segundo pedido, como o de uma conexão nova,
        // traz endereço e parâmetros frescos. As mensagens dos dois lotes vão
        // juntas, as perdidas primeiro; as que se repetem o decodificador
        // descarta pelo id.
        if fetch_result.push_server.is_empty() && cursor != "0" {
            let (novo, novos_cookies) = self.fetch_result(room_id, "0", user_agent).await?;
            fetch_result = juntar_lotes(fetch_result, novo);
            cookies = novos_cookies;
        }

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

/// Junta o lote pedido com `cursor` (mensagens perdidas na queda, sem
/// endereço do WebSocket) com um lote novo (endereço, `cursor`,
/// `internal_ext` e `route_params` atuais). As perdidas vêm primeiro.
fn juntar_lotes(
    perdidas: ProtoMessageFetchResult,
    novo: ProtoMessageFetchResult,
) -> ProtoMessageFetchResult {
    let mut messages = perdidas.messages;
    messages.extend(novo.messages);
    ProtoMessageFetchResult { messages, ..novo }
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

/// Plataforma que o `navigator.platform` de um navegador com este user agent
/// informaria.
fn platform_from_user_agent(user_agent: &str) -> &'static str {
    if user_agent.contains("Macintosh") || user_agent.contains("Mac OS X") {
        "MacIntel"
    } else if user_agent.contains("Android") {
        "Linux armv81"
    } else if user_agent.contains("Linux") || user_agent.contains("X11") {
        "Linux x86_64"
    } else {
        "Win32"
    }
}

/// Parâmetros da chamada `webcast/im/fetch`, na ordem em que o site assina.
fn fetch_query(
    config: &NativeConfig,
    room_id: u64,
    cursor: &str,
    ms_token: &str,
    user_agent: &str,
    identity: &str,
) -> String {
    // O site repete a versão completa do navegador aqui, sem o "Mozilla/".
    let browser_version = user_agent.strip_prefix("Mozilla/").unwrap_or(user_agent);
    let platform = config
        .browser_platform
        .as_deref()
        .unwrap_or_else(|| platform_from_user_agent(user_agent));
    let (width, height) = (config.screen.0.to_string(), config.screen.1.to_string());
    let language = config.language.as_str();
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in [
        ("version_code", "180800"),
        ("device_platform", "web"),
        ("cookie_enabled", "true"),
        ("screen_width", width.as_str()),
        ("screen_height", height.as_str()),
        ("browser_language", language),
        ("browser_platform", platform),
        ("browser_name", "Mozilla"),
        ("browser_version", browser_version),
        ("browser_online", "true"),
        ("tz_name", config.time_zone.as_str()),
        ("ws_direct", "1"),
        ("aid", "1988"),
        ("app_name", "tiktok_web"),
        ("live_id", "12"),
        ("version_code", "270000"),
        ("app_language", language),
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
        // O site sempre abre com `internal_ext=0`; a retomada vem do cursor.
        ("internal_ext", "0"),
        ("sup_ws_ds_opt", "1"),
        ("resp_content_type", "protobuf"),
        ("did_rule", "3"),
        ("webcast_language", language),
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
        let query = fetch_query(&NativeConfig::default(), 735, "0", "", UA, "anchor");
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
    fn query_padrao_nao_mudou() {
        // Os valores com que o modo nativo foi validado ao vivo.
        let query = fetch_query(&NativeConfig::default(), 735, "0", "", UA, "anchor");
        for field in [
            "screen_width=1536",
            "screen_height=864",
            "browser_language=pt-BR",
            "browser_platform=Win32",
            "tz_name=America%2FSao_Paulo",
            "app_language=pt-BR",
            "webcast_language=pt-BR",
        ] {
            assert!(query.contains(field), "faltou {field} em {query}");
        }
    }

    #[test]
    fn query_segue_a_configuracao() {
        let config = NativeConfig {
            language: "en-US".into(),
            time_zone: "Europe/Berlin".into(),
            screen: (1920, 1080),
            ..NativeConfig::default()
        };
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
        let query = fetch_query(&config, 735, "0", "", mac, "anchor");
        for field in [
            "screen_width=1920",
            "screen_height=1080",
            "browser_language=en-US",
            "app_language=en-US",
            "webcast_language=en-US",
            "tz_name=Europe%2FBerlin",
            "browser_platform=MacIntel",
        ] {
            assert!(query.contains(field), "faltou {field} em {query}");
        }

        let fixo = NativeConfig {
            browser_platform: Some("Linux x86_64".into()),
            ..config
        };
        let query = fetch_query(&fixo, 735, "0", "", mac, "anchor");
        assert!(query.contains("browser_platform=Linux+x86_64"), "{query}");
    }

    #[test]
    fn plataforma_vem_do_user_agent() {
        assert_eq!(platform_from_user_agent(UA), "Win32");
        assert_eq!(
            platform_from_user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36"),
            "Linux x86_64"
        );
        assert_eq!(
            platform_from_user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"),
            "MacIntel"
        );
    }

    #[test]
    fn identidade_que_funcionou_fica_guardada() {
        let config = NativeConfig {
            identity: "audience".into(),
            ..NativeConfig::default()
        };
        let signer = NativeSigner::with_config(config);
        assert_eq!(signer.current_identity(), "audience");
        // Simula o fallback acertando com `anchor`.
        signer.remember_identity(outra_identidade("audience"));
        assert_eq!(signer.current_identity(), "anchor");
        // Clones (o cliente guarda um `Arc`, mas o assinador também é `Clone`)
        // enxergam o mesmo valor.
        assert_eq!(signer.clone().current_identity(), "anchor");
        // A configuração original não muda.
        assert_eq!(signer.config().identity, "audience");
    }

    #[test]
    fn reconexao_junta_perdidas_e_lote_novo() {
        use crate::proto::BaseProtoMessage;
        let msg = |id| BaseProtoMessage {
            msg_id: id,
            ..Default::default()
        };
        let perdidas = ProtoMessageFetchResult {
            messages: vec![msg(1), msg(2)],
            cursor: "velho".into(),
            internal_ext: "ext-velho".into(),
            ..Default::default()
        };
        let novo = ProtoMessageFetchResult {
            messages: vec![msg(2), msg(3)],
            cursor: "novo".into(),
            internal_ext: "ext-novo".into(),
            push_server: "wss://webcast-ws.tiktok.com/webcast/im/push/v2/".into(),
            route_params: [("wrss".to_owned(), "abc".to_owned())].into(),
            ..Default::default()
        };
        let junto = juntar_lotes(perdidas, novo);
        let ids: Vec<i64> = junto.messages.iter().map(|m| m.msg_id).collect();
        // A repetida (2) fica: quem descarta é o decodificador, pelo id.
        assert_eq!(ids, [1, 2, 2, 3]);
        assert_eq!(junto.cursor, "novo");
        assert_eq!(junto.internal_ext, "ext-novo");
        assert!(!junto.push_server.is_empty());
        assert_eq!(junto.route_params["wrss"], "abc");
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
            "ttwid=abc; Path=/; Domain=.tiktok.com; HttpOnly"
                .parse()
                .unwrap(),
        );
        headers.append("set-cookie", "msToken=xyz; Path=/".parse().unwrap());
        headers.append("set-cookie", "ttwid=def; Path=/".parse().unwrap());

        let pairs = header_cookies(&headers);
        assert_eq!(cookie_header(&pairs), "ttwid=def; msToken=xyz");
    }

    #[tokio::test]
    async fn cookies_informados_dispensam_a_rede() {
        let informados = "ttwid=abc; msToken=xyz";
        let signer = NativeSigner::with_config(NativeConfig::default().with_cookies(informados));
        assert_eq!(signer.config().cookies.as_deref(), Some(informados));
        // Sem rede: `visitor_cookies` devolve o que foi informado.
        let devolvido = signer.visitor_cookies(UA).await.unwrap();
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
