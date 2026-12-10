//! Descobre a sala (room id) de um usuário e se ele está ao vivo, direto no TikTok.
//! Tenta a API do site e, se falhar, o HTML da página da live.

use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Result};

/// Situação da sala.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInfo {
    pub room_id: u64,
    pub is_live: bool,
    pub title: String,
}

/// `status` da sala no TikTok: 2 = ao vivo, 4 = encerrada.
const STATUS_LIVE: i64 = 2;

fn http(ua: &str) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(ua)
        .gzip(true)
        .build()?)
}

fn as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
    .filter(|&n| n != 0)
}

/// Lê `{ user: { roomId, status }, liveRoom: { status, title } }`.
fn parse_user_room(data: &Value) -> Option<RoomInfo> {
    let room_id = as_u64(data.pointer("/user/roomId")?)?;
    let status = data
        .pointer("/liveRoom/status")
        .or_else(|| data.pointer("/user/status"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let title = data
        .pointer("/liveRoom/title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some(RoomInfo {
        room_id,
        is_live: status == STATUS_LIVE,
        title,
    })
}

/// Interpreta a resposta JSON de `api-live/user/room/`.
pub fn parse_api_response(body: &str) -> Result<RoomInfo> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| Error::InvalidResponse(format!("JSON: {e}")))?;
    if let Some(code) = v
        .get("statusCode")
        .and_then(Value::as_i64)
        .filter(|&c| c != 0)
    {
        let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(Error::InvalidResponse(format!(
            "TikTok statusCode {code} {msg}"
        )));
    }
    v.get("data")
        .and_then(parse_user_room)
        .ok_or_else(|| Error::InvalidResponse("sem roomId na resposta do TikTok".into()))
}

/// Interpreta o HTML da página `@usuario/live` (bloco `SIGI_STATE`).
pub fn parse_live_html(html: &str) -> Result<RoomInfo> {
    const START: &str = r#"<script id="SIGI_STATE" type="application/json">"#;
    let start = html.find(START).ok_or_else(|| {
        Error::InvalidResponse("HTML sem SIGI_STATE (bloqueado ou captcha?)".into())
    })? + START.len();
    let end = html[start..]
        .find("</script>")
        .ok_or_else(|| Error::InvalidResponse("SIGI_STATE sem fim".into()))?;
    let v: Value = serde_json::from_str(&html[start..start + end])
        .map_err(|e| Error::InvalidResponse(format!("SIGI_STATE: {e}")))?;
    v.pointer("/LiveRoom/liveRoomUserInfo")
        .and_then(parse_user_room)
        .ok_or_else(|| Error::InvalidResponse("SIGI_STATE sem LiveRoom".into()))
}

/// Busca a sala do usuário no TikTok.
pub async fn fetch_room_info(unique_id: &str, user_agent: &str) -> Result<RoomInfo> {
    let client = http(user_agent)?;
    let api = async {
        let body = client
            .get("https://www.tiktok.com/api-live/user/room/")
            .query(&[
                ("aid", "1988"),
                ("app_name", "tiktok_web"),
                ("device_platform", "web_pc"),
                ("app_language", "en"),
                ("browser_language", "en-US"),
                ("uniqueId", unique_id),
                ("sourceType", "54"),
            ])
            .header("Referer", "https://www.tiktok.com/")
            .send()
            .await?
            .text()
            .await?;
        parse_api_response(&body)
    };
    match api.await {
        Ok(info) => Ok(info),
        Err(first) => {
            let html = client
                .get(format!("https://www.tiktok.com/@{unique_id}/live"))
                .header("Accept", "text/html")
                .send()
                .await?
                .text()
                .await?;
            parse_live_html(&html)
                .map_err(|second| Error::InvalidResponse(format!("API: {first}; HTML: {second}")))
        }
    }
}
