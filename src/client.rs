//! Cliente de rede: assina, conecta, mantém viva, reconecta e entrega eventos.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::decoder::{Decoder, DecoderConfig, DecoderStats, EventFilter};
use crate::error::{Error, Result};
use crate::events::Event;
use crate::frame::{self, Frame};
use crate::proto::ProtoMessageFetchResult;
use crate::sign::{EulerSigner, SignRequest, SignedConnection, Signer};

const DEFAULT_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36";

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn ws_err(e: tokio_tungstenite::tungstenite::Error) -> Error {
    Error::WebSocket(Box::new(e))
}

/// Configura e cria um [`LiveClient`].
#[derive(Debug)]
pub struct LiveClientBuilder {
    unique_id: String,
    room_id: Option<u64>,
    signer: Option<Arc<dyn Signer>>,
    api_key: Option<String>,
    sign_url: Option<String>,
    decoder: DecoderConfig,
    user_agent: String,
    max_reconnects: u32,
    connect_timeout: Duration,
    heartbeat: Duration,
    channel_capacity: usize,
    #[cfg(feature = "browser")]
    browser: Option<crate::browser::BrowserOptions>,
}

impl LiveClientBuilder {
    /// Modo navegador: usa o Chrome instalado no lugar do servidor de
    /// assinatura. Sem chave, sem terceiros.
    #[cfg(feature = "browser")]
    pub fn browser(self) -> Self {
        self.browser_options(crate::browser::BrowserOptions::default())
    }
    /// Modo navegador com opções (janela visível, caminho do Chrome...).
    #[cfg(feature = "browser")]
    pub fn browser_options(mut self, opts: crate::browser::BrowserOptions) -> Self {
        self.browser = Some(opts);
        self
    }
    /// Pula a busca da sala e conecta direto neste room id.
    pub fn room_id(mut self, id: u64) -> Self {
        self.room_id = Some(id);
        self
    }
    /// Chave do Euler Stream (também lida da variável `FAISCA_API_KEY`).
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }
    /// Outro servidor de assinatura compatível com o Euler.
    pub fn sign_server_url(mut self, url: impl Into<String>) -> Self {
        self.sign_url = Some(url.into());
        self
    }
    /// Usa um assinador próprio.
    pub fn signer(mut self, signer: Arc<dyn Signer>) -> Self {
        self.signer = Some(signer);
        self
    }
    /// Assina localmente (`X-Gnarly`), sem servidor nem chave.
    ///
    /// É o caminho mais curto: a Faísca pega um `ttwid` de visitante e monta
    /// a conexão sozinha.
    #[cfg(feature = "native")]
    pub fn native(mut self) -> Self {
        self.signer = Some(Arc::new(crate::sign::NativeSigner::new()));
        self
    }
    /// Assina localmente reaproveitando os cookies de uma sessão do
    /// `tiktok.com` (formato `a=1; b=2`).
    ///
    /// Opcional: sem isto a Faísca usa os cookies de visitante e funciona
    /// igual. Serve para quem quer usar uma sessão específica.
    #[cfg(feature = "native")]
    pub fn native_cookies(mut self, cookies: impl Into<String>) -> Self {
        self.signer = Some(Arc::new(crate::sign::NativeSigner::with_config(
            crate::sign::NativeConfig::default().with_cookies(cookies),
        )));
        self
    }
    /// Igual a [`native`](Self::native), com ajustes do assinador.
    #[cfg(feature = "native")]
    pub fn native_config(mut self, config: crate::sign::NativeConfig) -> Self {
        self.signer = Some(Arc::new(crate::sign::NativeSigner::with_config(config)));
        self
    }
    /// Quais eventos decodificar.
    pub fn filter(mut self, filter: EventFilter) -> Self {
        self.decoder.filter = filter;
        self
    }
    /// Entregar eventos do histórico enviado na conexão (padrão: não).
    pub fn emit_history(mut self, yes: bool) -> Self {
        self.decoder.emit_history = yes;
        self
    }
    /// Entregar [`Event::Raw`] para mensagens desconhecidas.
    pub fn emit_raw(mut self, yes: bool) -> Self {
        self.decoder.emit_raw = yes;
        self
    }
    /// Após quanto tempo parado um combo é encerrado sozinho (padrão: 10 s).
    pub fn streak_timeout(mut self, t: Duration) -> Self {
        self.decoder.gifts.streak_timeout = t;
        self
    }
    /// Configuração completa do decodificador.
    pub fn decoder_config(mut self, cfg: DecoderConfig) -> Self {
        self.decoder = cfg;
        self
    }
    /// Quantas vezes seguidas tentar reconectar (padrão: 5; 0 desliga).
    pub fn max_reconnects(mut self, n: u32) -> Self {
        self.max_reconnects = n;
        self
    }
    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = ua.into();
        self
    }
    pub fn connect_timeout(mut self, t: Duration) -> Self {
        self.connect_timeout = t;
        self
    }
    /// Tamanho da fila de eventos (padrão: 4096). Se você não ler, a conexão
    /// espera; nenhum evento é descartado.
    pub fn channel_capacity(mut self, n: usize) -> Self {
        self.channel_capacity = n.max(1);
        self
    }

    pub fn build(self) -> Result<LiveClient> {
        let unique_id = crate::normalize_unique_id(&self.unique_id)?;
        let signer = match self.signer {
            Some(s) => s,
            None => {
                let key = self
                    .api_key
                    .or_else(|| std::env::var("FAISCA_API_KEY").ok())
                    .filter(|k| !k.is_empty());
                let mut s = EulerSigner::new(key);
                if let Some(u) = self.sign_url {
                    s = s.with_base_url(u);
                }
                Arc::new(s)
            }
        };
        Ok(LiveClient {
            cfg: Arc::new(Config {
                unique_id,
                room_id: self.room_id,
                signer,
                decoder: self.decoder,
                user_agent: self.user_agent,
                max_reconnects: self.max_reconnects,
                connect_timeout: self.connect_timeout,
                heartbeat: self.heartbeat,
                channel_capacity: self.channel_capacity,
                #[cfg(feature = "browser")]
                browser: self.browser,
            }),
        })
    }
}

#[derive(Debug)]
struct Config {
    unique_id: String,
    room_id: Option<u64>,
    signer: Arc<dyn Signer>,
    decoder: DecoderConfig,
    user_agent: String,
    max_reconnects: u32,
    connect_timeout: Duration,
    heartbeat: Duration,
    channel_capacity: usize,
    #[cfg(feature = "browser")]
    browser: Option<crate::browser::BrowserOptions>,
}

/// Cliente para uma live.
#[derive(Debug, Clone)]
pub struct LiveClient {
    cfg: Arc<Config>,
}

impl LiveClient {
    /// Começa a configurar. Aceita `usuario`, `@usuario` ou a URL da live.
    pub fn builder(unique_id: impl Into<String>) -> LiveClientBuilder {
        LiveClientBuilder {
            unique_id: unique_id.into(),
            room_id: None,
            signer: None,
            api_key: None,
            sign_url: None,
            decoder: DecoderConfig::default(),
            user_agent: DEFAULT_UA.into(),
            max_reconnects: 5,
            connect_timeout: Duration::from_secs(20),
            heartbeat: Duration::from_secs(10),
            channel_capacity: 4096,
            #[cfg(feature = "browser")]
            browser: None,
        }
    }

    pub fn unique_id(&self) -> &str {
        &self.cfg.unique_id
    }

    /// Consulta se o usuário está ao vivo (e o room id), sem conectar.
    pub async fn room_info(&self) -> Result<crate::room::RoomInfo> {
        crate::room::fetch_room_info(&self.cfg.unique_id, &self.cfg.user_agent).await
    }

    /// Conecta. Erros da primeira conexão (usuário offline, assinatura,
    /// rede) voltam aqui; depois disso, quedas viram [`Event::Reconnecting`].
    pub async fn connect(&self) -> Result<LiveConnection> {
        #[cfg(feature = "browser")]
        if let Some(opts) = self.cfg.browser.clone() {
            return connect_browser(self.cfg.clone(), opts).await;
        }
        let cfg = self.cfg.clone();
        let mut decoder = Decoder::new(cfg.decoder.clone());
        let room = match cfg.room_id {
            Some(id) => Some(id),
            None => match crate::room::fetch_room_info(&cfg.unique_id, &cfg.user_agent).await {
                Ok(info) if !info.is_live => return Err(Error::UserOffline),
                Ok(info) => Some(info.room_id),
                // Sem acesso ao TikTok: deixa o servidor de assinatura procurar.
                Err(_) => None,
            },
        };
        let signed = sign(&cfg, room, None).await?;
        let room_id = signed.room_id;
        let (ws, cursor, ext, initial) = open(&cfg, signed, &mut decoder).await?;

        let (tx, rx) = mpsc::channel(cfg.channel_capacity);
        let (stop_tx, stop_rx) = watch::channel(false);
        let stats = Arc::new(Mutex::new(decoder.stats()));
        let task = tokio::spawn(run(
            cfg,
            Session {
                ws,
                room_id,
                cursor,
                internal_ext: ext,
            },
            decoder,
            initial,
            tx,
            stop_rx,
            stats.clone(),
        ));
        Ok(LiveConnection {
            rx,
            stop: stop_tx,
            task: Some(task),
            room_id,
            stats,
        })
    }
}

/// Conexão ativa. Leia com [`LiveConnection::recv`].
#[derive(Debug)]
pub struct LiveConnection {
    rx: mpsc::Receiver<Event>,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
    room_id: u64,
    stats: Arc<Mutex<DecoderStats>>,
}

impl LiveConnection {
    /// Próximo evento. `None` quando a conexão terminou de vez.
    pub async fn recv(&mut self) -> Option<Event> {
        self.rx.recv().await
    }
    pub fn room_id(&self) -> u64 {
        self.room_id
    }
    /// Contadores (mensagens, duplicatas descartadas, presentes, diamantes...).
    pub fn stats(&self) -> DecoderStats {
        *self.stats.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Fecha a conexão e espera a tarefa terminar.
    pub async fn close(mut self) {
        let _ = self.stop.send(true);
        if let Some(t) = self.task.take() {
            let _ = t.await;
        }
    }
}

impl Drop for LiveConnection {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

// ------------------------------------------------------------------ internos

struct Session {
    ws: Ws,
    room_id: u64,
    cursor: String,
    internal_ext: String,
}

async fn sign(
    cfg: &Config,
    room_id: Option<u64>,
    cursor: Option<&str>,
) -> Result<SignedConnection> {
    let req = SignRequest {
        unique_id: &cfg.unique_id,
        room_id,
        cursor,
        user_agent: &cfg.user_agent,
    };
    tokio::time::timeout(cfg.connect_timeout, cfg.signer.sign(req))
        .await
        .map_err(|_| Error::Timeout("assinatura"))?
}

/// Parâmetros da URL do WebSocket (iguais aos do site).
fn ws_url(cfg: &Config, r: &ProtoMessageFetchResult, room_id: u64) -> Result<String> {
    let mut url = url::Url::parse(&r.push_server).map_err(|e| {
        Error::InvalidResponse(format!("push_server inválido {:?}: {e}", r.push_server))
    })?;
    let ua = &cfg.user_agent;
    let (browser_name, browser_version) = ua.split_once('/').unwrap_or(("Mozilla", ua));
    let platform = if ua.contains("Macintosh") {
        "MacIntel"
    } else {
        "Win32"
    };
    let rtt = format!("{:.3}", 100.0 + fastrand::f64() * 100.0);
    let room = room_id.to_string();
    {
        let mut q = url.query_pairs_mut();
        for (k, v) in [
            ("version_code", "180800"),
            ("aid", "1988"),
            ("app_language", "en"),
            ("app_name", "tiktok_web"),
            ("browser_platform", platform),
            ("browser_language", "en-US"),
            ("browser_name", browser_name),
            ("browser_version", browser_version),
            ("browser_online", "true"),
            ("cookie_enabled", "true"),
            ("tz_name", "Europe/Berlin"),
            ("device_platform", "web"),
            ("identity", "audience"),
            ("live_id", "12"),
            ("webcast_language", "en"),
            ("ws_direct", "0"),
            ("sup_ws_ds_opt", "1"),
            ("update_version_code", "2.0.0"),
            ("did_rule", "3"),
            ("screen_height", "1080"),
            ("screen_width", "1920"),
            ("heartbeat_duration", "0"),
            ("resp_content_type", "protobuf"),
            ("history_comment_count", "6"),
            ("client_enter", "1"),
            ("last_rtt", &rtt),
            ("compress", "gzip"),
            ("room_id", &room),
            ("internal_ext", &r.internal_ext),
            ("cursor", &r.cursor),
        ] {
            q.append_pair(k, v);
        }
        let mut extra: Vec<_> = r
            .route_params
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .collect();
        extra.sort();
        for (k, v) in extra {
            q.append_pair(k, v);
        }
        q.append_pair("version_code", "270000");
    }
    Ok(url.into())
}

/// Conecta o WebSocket e entra na sala. Devolve também os eventos do lote inicial.
async fn open(
    cfg: &Config,
    signed: SignedConnection,
    decoder: &mut Decoder,
) -> Result<(Ws, String, String, Vec<Event>)> {
    let r = signed.fetch_result;
    if r.cursor.is_empty() {
        return Err(Error::InvalidResponse("lote inicial sem cursor".into()));
    }
    if r.push_server.is_empty() {
        return Err(Error::InvalidResponse(
            "lote inicial sem push_server".into(),
        ));
    }
    let mut initial = Vec::new();
    decoder.process(&r, Instant::now(), &mut initial);

    let url = ws_url(cfg, &r, signed.room_id)?;
    let mut req = url.into_client_request().map_err(ws_err)?;
    let h = req.headers_mut();
    h.insert(
        "User-Agent",
        HeaderValue::from_str(&cfg.user_agent)
            .map_err(|e| Error::InvalidResponse(e.to_string()))?,
    );
    if !signed.cookies.is_empty() {
        h.insert(
            "Cookie",
            HeaderValue::from_str(&signed.cookies)
                .map_err(|e| Error::InvalidResponse(e.to_string()))?,
        );
    }
    let (mut ws, _resp) =
        tokio::time::timeout(cfg.connect_timeout, tokio_tungstenite::connect_async(req))
            .await
            .map_err(|_| Error::Timeout("conexão do WebSocket"))?
            .map_err(ws_err)?;

    let room = i64::try_from(signed.room_id)
        .map_err(|_| Error::InvalidResponse("room id grande demais".into()))?;
    let enter_id = fastrand::i64(1..i64::MAX);
    ws.send(WsMessage::Binary(frame::enter_room(room, enter_id).into()))
        .await
        .map_err(ws_err)?;
    Ok((ws, r.cursor, r.internal_ext, initial))
}

enum End {
    /// Usuário fechou ou parou de ler.
    Stopped,
    /// A live acabou.
    StreamEnded,
    /// Caiu (pode reconectar).
    Dropped(String),
}

async fn run(
    cfg: Arc<Config>,
    mut s: Session,
    mut decoder: Decoder,
    initial: Vec<Event>,
    tx: mpsc::Sender<Event>,
    mut stop: watch::Receiver<bool>,
    stats: Arc<Mutex<DecoderStats>>,
) {
    let mut pending = initial;
    let mut attempt: u32 = 0;
    let reason = loop {
        if tx
            .send(Event::Connected { room_id: s.room_id })
            .await
            .is_err()
        {
            break "fechado".to_owned();
        }
        let started = Instant::now();
        let end = session(
            &cfg,
            &mut s,
            &mut decoder,
            std::mem::take(&mut pending),
            &tx,
            &mut stop,
            &stats,
        )
        .await;
        let _ = s.ws.close(None).await;
        let why = match end {
            End::Stopped => break "fechado".to_owned(),
            End::StreamEnded => break "a live acabou".to_owned(),
            End::Dropped(why) => why,
        };
        if started.elapsed() > Duration::from_secs(60) {
            attempt = 0; // conexão estável: zera as tentativas
        }
        // Reconexão com backoff exponencial. O decodificador é mantido: as
        // duplicatas e os combos abertos continuam sendo rastreados.
        let mut reconnected = None;
        while attempt < cfg.max_reconnects {
            attempt += 1;
            if tx.send(Event::Reconnecting { attempt }).await.is_err() {
                return;
            }
            let wait = Duration::from_millis(500u64 << attempt.min(6)).min(Duration::from_secs(30));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            let res = async {
                let signed = sign(&cfg, Some(s.room_id), Some(&s.cursor)).await?;
                let room = signed.room_id;
                open(&cfg, signed, &mut decoder).await.map(|o| (room, o))
            }
            .await;
            match res {
                Ok((room, (ws, cursor, ext, init))) => {
                    reconnected = Some(Session {
                        ws,
                        room_id: room,
                        cursor,
                        internal_ext: ext,
                    });
                    pending = init;
                    break;
                }
                Err(Error::UserOffline) => break,
                Err(_) => continue,
            }
        }
        match reconnected {
            Some(new) => s = new,
            None => break why,
        }
    };
    let _ = tx.send(Event::Disconnected { reason }).await;
}

async fn session(
    cfg: &Config,
    s: &mut Session,
    decoder: &mut Decoder,
    initial: Vec<Event>,
    tx: &mpsc::Sender<Event>,
    stop: &mut watch::Receiver<bool>,
    stats: &Mutex<DecoderStats>,
) -> End {
    let mut out: Vec<Event> = initial;
    let mut hb_seq: i64 = 1;
    let room = s.room_id as i64;
    let mut hb = tokio::time::interval(cfg.heartbeat);
    hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sweep = tokio::time::interval(Duration::from_secs(1));
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        // Entrega o que estiver pendente (em ordem, sem descartar nada).
        let mut ended = false;
        for ev in out.drain(..) {
            ended |= matches!(ev, Event::StreamEnd(_));
            if tx.send(ev).await.is_err() {
                return End::Stopped;
            }
        }
        if ended {
            return End::StreamEnded;
        }
        if *stop.borrow() {
            return End::Stopped;
        }

        tokio::select! {
            biased;
            _ = stop.changed() => return End::Stopped,
            msg = s.ws.next() => match msg {
                Some(Ok(WsMessage::Binary(data))) => {
                    match frame::decode_frame(data) {
                        Ok(Frame::Messages { log_id, result }) => {
                            if result.need_ack && log_id != 0 && !result.internal_ext.is_empty() {
                                let ack = frame::ack(log_id, &result.internal_ext);
                                if let Err(e) = s.ws.send(WsMessage::Binary(ack.into())).await {
                                    return End::Dropped(format!("falha ao enviar ACK: {e}"));
                                }
                            }
                            if !result.cursor.is_empty() {
                                s.cursor.clone_from(&result.cursor);
                            }
                            if !result.internal_ext.is_empty() {
                                s.internal_ext.clone_from(&result.internal_ext);
                            }
                            decoder.process(&result, Instant::now(), &mut out);
                            if let Ok(mut st) = stats.lock() { *st = decoder.stats(); }
                        }
                        Ok(_) => {}
                        Err(_) => {
                            // Frame corrompido: conta e segue, nunca derruba a conexão.
                            if let Ok(mut st) = stats.lock() { st.decode_errors += 1; }
                        }
                    }
                }
                Some(Ok(WsMessage::Close(f))) => {
                    return End::Dropped(f.map_or_else(|| "o servidor fechou".into(), |f| format!("o servidor fechou: {} {}", f.code, f.reason)));
                }
                Some(Ok(_)) => {} // ping/pong/texto: o tungstenite responde pings sozinho
                Some(Err(e)) => return End::Dropped(e.to_string()),
                None => return End::Dropped("conexão encerrada".into()),
            },
            _ = hb.tick() => {
                if let Err(e) = s.ws.send(WsMessage::Binary(frame::heartbeat(room, hb_seq).into())).await {
                    return End::Dropped(format!("falha no heartbeat: {e}"));
                }
                hb_seq += 1;
            }
            _ = sweep.tick() => decoder.sweep(Instant::now(), &mut out),
        }
    }
}

// ------------------------------------------------------------ modo navegador

#[cfg(feature = "browser")]
async fn connect_browser(
    cfg: Arc<Config>,
    opts: crate::browser::BrowserOptions,
) -> Result<LiveConnection> {
    use crate::browser::{frame_bytes, is_webcast_socket, room_id_from_url, Chrome};

    // Checagem rápida: se o TikTok disser que está offline, nem abre o Chrome.
    let known_room = match cfg.room_id {
        Some(id) => Some(id),
        None => match crate::room::fetch_room_info(&cfg.unique_id, &cfg.user_agent).await {
            Ok(info) if !info.is_live => return Err(Error::UserOffline),
            Ok(info) => Some(info.room_id),
            Err(_) => None,
        },
    };

    let mut chrome = Chrome::launch(&opts).await?;
    let page = opts
        .page_url
        .clone()
        .unwrap_or_else(|| format!("https://www.tiktok.com/@{}/live", cfg.unique_id));
    chrome.open_page(&page, opts.block_video).await?;

    // Espera o site abrir o WebSocket da live.
    let mut sockets: Vec<String> = Vec::new();
    let mut room_id = known_room.unwrap_or(0);
    let mut early: Vec<serde_json::Value> = Vec::new();
    let espera = tokio::time::timeout(opts.open_timeout, async {
        loop {
            let ev = chrome.next_event().await?;
            match ev["method"].as_str() {
                Some("Network.webSocketCreated") => {
                    let url = ev["params"]["url"].as_str().unwrap_or("");
                    if is_webcast_socket(url) {
                        if let Some(r) = room_id_from_url(url) {
                            room_id = r;
                        }
                        sockets.push(ev["params"]["requestId"].as_str().unwrap_or("").to_owned());
                        return Ok::<_, Error>(());
                    }
                }
                Some("Network.webSocketFrameReceived") => early.push(ev),
                Some("Inspector.detached") | Some("Target.targetCrashed") => {
                    return Err(Error::Browser("a aba do Chrome fechou".into()));
                }
                _ => {}
            }
        }
    })
    .await;
    if espera.is_err() {
        // Sem socket: quase sempre o TikTok mandou o navegador para o login.
        // Vale dizer isso em vez do genérico "não abriu a conexão".
        let endereco = tokio::time::timeout(
            Duration::from_secs(5),
            chrome.eval("location.href + ' :: ' + document.title"),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
        if endereco.contains("/login") {
            return Err(Error::Browser(format!(
                "o Chrome foi mandado para a tela de login do TikTok ({endereco}). \
                 Use um perfil que já esteja aberto no site (BrowserOptions::profile) \
                 ou entre no TikTok uma vez nesse perfil e tente de novo."
            )));
        }
        return Err(Error::Browser(format!(
            "o site do TikTok não abriu a conexão da live a tempo (live offline, \
             captcha ou bloqueio). Página: {endereco}. Tente com \
             BrowserOptions {{ headless: false, .. }} para ver a página"
        )));
    }
    // O timeout já foi tratado acima; aqui só resta o resultado do laço.
    match espera {
        Ok(resultado) => resultado?,
        Err(_) => unreachable!("timeout tratado acima"),
    }

    let (tx, rx) = mpsc::channel(cfg.channel_capacity);
    let (stop_tx, mut stop) = watch::channel(false);
    let decoder = Decoder::new(cfg.decoder.clone());
    let stats = Arc::new(Mutex::new(decoder.stats()));
    let stats2 = stats.clone();
    let task = tokio::spawn(async move {
        let mut decoder = decoder;
        let mut out: Vec<Event> = Vec::new();
        let mut sweep = tokio::time::interval(Duration::from_secs(1));
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_frame = Instant::now();
        let mut reloads: u32 = 0;
        let mut pending = early.into_iter();

        if tx.send(Event::Connected { room_id }).await.is_err() {
            return;
        }
        let reason: String = loop {
            let mut ended = false;
            for ev in out.drain(..) {
                ended |= matches!(ev, Event::StreamEnd(_));
                if tx.send(ev).await.is_err() {
                    return;
                }
            }
            if ended {
                break "a live acabou".into();
            }

            let ev = if let Some(e) = pending.next() {
                e
            } else {
                tokio::select! {
                    _ = stop.changed() => return,
                    _ = sweep.tick() => {
                        decoder.sweep(Instant::now(), &mut out);
                        // Sem mensagens há muito tempo: recarrega a página.
                        if last_frame.elapsed() > Duration::from_secs(90) {
                            if reloads >= cfg.max_reconnects {
                                break "a página parou de receber mensagens".into();
                            }
                            reloads += 1;
                            last_frame = Instant::now();
                            if tx.send(Event::Reconnecting { attempt: reloads }).await.is_err() { return; }
                            if let Err(e) = chrome.reload().await { break e.to_string(); }
                        }
                        continue;
                    }
                    ev = chrome.next_event() => match ev {
                        Ok(ev) => ev,
                        Err(e) => break e.to_string(),
                    },
                }
            };

            let params = &ev["params"];
            match ev["method"].as_str() {
                Some("Network.webSocketCreated") => {
                    if is_webcast_socket(params["url"].as_str().unwrap_or("")) {
                        sockets.push(params["requestId"].as_str().unwrap_or("").to_owned());
                    }
                }
                Some("Network.webSocketClosed") => {
                    let id = params["requestId"].as_str().unwrap_or("");
                    sockets.retain(|s| s != id);
                }
                Some("Network.webSocketFrameReceived") => {
                    let id = params["requestId"].as_str().unwrap_or("");
                    if !sockets.iter().any(|s| s == id) {
                        continue;
                    }
                    let Some(bin) = frame_bytes(params) else {
                        continue;
                    };
                    last_frame = Instant::now();
                    reloads = 0;
                    match frame::decode_frame(bin.into()) {
                        Ok(Frame::Messages { result, .. }) => {
                            decoder.process(&result, Instant::now(), &mut out);
                            if let Ok(mut st) = stats2.lock() {
                                *st = decoder.stats();
                            }
                        }
                        Ok(_) => {}
                        Err(_) => {
                            if let Ok(mut st) = stats2.lock() {
                                st.decode_errors += 1;
                            }
                        }
                    }
                }
                Some("Inspector.detached") | Some("Target.targetCrashed") => {
                    break "a aba do Chrome fechou".into()
                }
                _ => {}
            }
        };
        let _ = tx.send(Event::Disconnected { reason }).await;
        drop(chrome);
    });
    Ok(LiveConnection {
        rx,
        stop: stop_tx,
        task: Some(task),
        room_id,
        stats,
    })
}
