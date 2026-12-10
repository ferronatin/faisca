//! Modo navegador: abre a live num Chrome (sem janela, por padrão) e lê as
//! mensagens que o próprio site do TikTok recebe, pelo Chrome DevTools Protocol.
//!
//! Não precisa de servidor de assinatura nem de chave: quem fala com o TikTok
//! é o site oficial, exatamente como para qualquer pessoa assistindo. A Faísca
//! só observa os frames do WebSocket e os decodifica.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::error::{Error, Result};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Opções do modo navegador.
#[derive(Debug, Clone)]
pub struct BrowserOptions {
    /// Caminho do Chrome/Chromium/Edge. Se `None`, procura sozinho
    /// (ou usa a variável `FAISCA_CHROME`).
    pub chrome_path: Option<PathBuf>,
    /// `false` mostra a janela. Útil se o TikTok pedir captcha: você mesmo
    /// resolve na janela e a Faísca continua.
    pub headless: bool,
    /// Bloqueia o vídeo da live para economizar banda e CPU.
    pub block_video: bool,
    /// Quanto esperar o site abrir a conexão da live.
    pub open_timeout: Duration,
    /// Argumentos extras para o Chrome.
    pub extra_args: Vec<String>,
    /// Página a abrir no lugar de `https://www.tiktok.com/@usuario/live`
    /// (usado nos testes).
    pub page_url: Option<String>,
}

impl Default for BrowserOptions {
    fn default() -> Self {
        Self {
            chrome_path: None,
            headless: true,
            block_video: false,
            open_timeout: Duration::from_secs(45),
            extra_args: Vec::new(),
            page_url: None,
        }
    }
}

fn err(msg: impl Into<String>) -> Error {
    Error::Browser(msg.into())
}

/// Procura um navegador baseado em Chromium instalado.
pub fn find_chrome(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        return if p.exists() {
            Ok(p.to_owned())
        } else {
            Err(err(format!("Chrome não encontrado em {}", p.display())))
        };
    }
    if let Some(p) = std::env::var_os("FAISCA_CHROME").map(PathBuf::from) {
        if p.exists() {
            return Ok(p);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for base in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(b) = std::env::var_os(base).map(PathBuf::from) {
                candidates.push(b.join(r"Google\Chrome\Application\chrome.exe"));
                candidates.push(b.join(r"Microsoft\Edge\Application\msedge.exe"));
                candidates.push(b.join(r"Chromium\Application\chrome.exe"));
                candidates.push(b.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
            }
        }
    } else if cfg!(target_os = "macos") {
        for app in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ] {
            candidates.push(app.into());
        }
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "brave-browser",
        "chrome",
    ];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for n in names {
                candidates.push(dir.join(n));
                if cfg!(windows) {
                    candidates.push(dir.join(format!("{n}.exe")));
                }
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| err("nenhum Chrome/Chromium/Edge encontrado; instale um ou informe o caminho em BrowserOptions::chrome_path ou FAISCA_CHROME"))
}

/// Um Chrome controlado pela Faísca. Fecha sozinho (e apaga o perfil
/// temporário) quando é descartado.
#[derive(Debug)]
pub struct Chrome {
    _child: Child,
    profile: PathBuf,
    ws: Ws,
    next_id: u64,
    session: Option<String>,
    queue: VecDeque<Value>,
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // `kill_on_drop` encerra o processo; o perfil é só lixo temporário.
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

impl Chrome {
    /// Abre o Chrome e conecta no DevTools.
    pub async fn launch(opts: &BrowserOptions) -> Result<Self> {
        let exe = find_chrome(opts.chrome_path.as_deref())?;
        let profile = std::env::temp_dir().join(format!(
            "faisca-chrome-{}-{}",
            std::process::id(),
            fastrand::u64(..)
        ));
        let mut cmd = Command::new(&exe);
        cmd.arg("--remote-debugging-port=0")
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--mute-audio",
                "--autoplay-policy=no-user-gesture-required",
                "--disable-background-timer-throttling",
                "--disable-backgrounding-occluded-windows",
                "--disable-renderer-backgrounding",
                "--window-size=1280,800",
            ])
            .args(&opts.extra_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if opts.headless {
            cmd.arg("--headless=new");
        }
        cmd.arg("about:blank");
        let mut child = cmd
            .spawn()
            .map_err(|e| err(format!("não consegui abrir {}: {e}", exe.display())))?;

        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| err("sem stderr do Chrome"))?;
        let mut lines = BufReader::new(stderr).lines();
        let ws_url = tokio::time::timeout(Duration::from_secs(30), async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(url) = line.split("DevTools listening on ").nth(1) {
                    return Some(url.trim().to_owned());
                }
            }
            None
        })
        .await
        .map_err(|_| err("o Chrome não iniciou o DevTools a tempo"))?
        .ok_or_else(|| err("o Chrome fechou antes de iniciar o DevTools"))?;
        // Continua drenando o stderr para o Chrome nunca travar com o pipe cheio.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });

        let (ws, _) = tokio_tungstenite::connect_async(ws_url.as_str())
            .await
            .map_err(|e| Error::WebSocket(Box::new(e)))?;
        Ok(Self {
            _child: child,
            profile,
            ws,
            next_id: 1,
            session: None,
            queue: VecDeque::new(),
        })
    }

    async fn read(&mut self) -> Result<Value> {
        loop {
            match self.ws.next().await {
                Some(Ok(WsMessage::Text(t))) => {
                    return serde_json::from_str(t.as_str())
                        .map_err(|e| err(format!("JSON do DevTools inválido: {e}")));
                }
                Some(Ok(WsMessage::Close(_))) | None => return Err(err("o Chrome fechou")),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(Error::WebSocket(Box::new(e))),
            }
        }
    }

    /// Chama um método do DevTools e espera a resposta. Eventos que chegarem
    /// no meio ficam guardados para [`Chrome::next_event`].
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = &self.session {
            msg["sessionId"] = json!(s);
        }
        self.ws
            .send(WsMessage::Text(msg.to_string().into()))
            .await
            .map_err(|e| Error::WebSocket(Box::new(e)))?;
        loop {
            let v = self.read().await?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(e) = v.get("error") {
                    return Err(err(format!("{method}: {e}")));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            if v.get("method").is_some() {
                self.queue.push_back(v);
            }
        }
    }

    /// Abre uma aba nova já monitorando a rede e navega até `url`.
    pub async fn open_page(&mut self, url: &str, block_video: bool) -> Result<()> {
        let target = self
            .call("Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        let target_id = target["targetId"]
            .as_str()
            .ok_or_else(|| err("sem targetId"))?
            .to_owned();
        let attached = self
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        self.session = Some(
            attached["sessionId"]
                .as_str()
                .ok_or_else(|| err("sem sessionId"))?
                .to_owned(),
        );
        self.call(
            "Network.enable",
            json!({ "maxTotalBufferSize": 0, "maxResourceBufferSize": 0 }),
        )
        .await?;
        self.call("Page.enable", json!({})).await?;
        if block_video {
            let patterns = ["*.flv*", "*.m3u8*", "*.ts?*", "*pull-*", "*.mp4*"];
            self.call("Network.setBlockedURLs", json!({ "urls": patterns }))
                .await?;
        }
        self.call("Page.navigate", json!({ "url": url })).await?;
        Ok(())
    }

    /// Recarrega a página (o site reconecta a live sozinho).
    pub async fn reload(&mut self) -> Result<()> {
        self.call("Page.reload", json!({ "ignoreCache": true }))
            .await
            .map(|_| ())
    }

    /// Próximo evento do DevTools (`{"method": ..., "params": ...}`).
    pub async fn next_event(&mut self) -> Result<Value> {
        if let Some(v) = self.queue.pop_front() {
            return Ok(v);
        }
        loop {
            let v = self.read().await?;
            if v.get("method").is_some() {
                return Ok(v);
            }
        }
    }
}

/// `true` se a URL é o WebSocket de mensagens da live.
pub fn is_webcast_socket(url: &str) -> bool {
    url.contains("/webcast/im/") || (url.contains("webcast") && url.contains("ws_proxy"))
}

/// Lê o `room_id` da URL do WebSocket.
pub fn room_id_from_url(url: &str) -> Option<u64> {
    url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == "room_id")
        .and_then(|(_, v)| v.parse().ok())
}

/// Extrai o frame binário de um evento `Network.webSocketFrameReceived`
/// (o DevTools manda binário em base64).
pub fn binary_frame(params: &Value) -> Option<Vec<u8>> {
    use base64::Engine;
    let resp = params.get("response")?;
    if resp.get("opcode").and_then(Value::as_i64) != Some(2) {
        return None;
    }
    base64::engine::general_purpose::STANDARD
        .decode(resp.get("payloadData")?.as_str()?)
        .ok()
}
