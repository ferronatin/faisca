//! X-Bogus: a assinatura que o site do TikTok anexa às requisições de API
//! (`?_signature=` / `&X-Bogus=`).
//!
//! A conta: dois MD5 do corpo, dois da query, um MD5 do user agent passado por
//! RC4 + base64, um relógio em segundos e uma constante (`magic`). Tudo isso
//! vira um sal de 22 bytes, é embaralhado, passa por RC4 com a chave `0xFF` e
//! sai em base64 com um alfabeto próprio — 28 caracteres, sempre começando em
//! `DFS`.

use super::crypto::{base64, md5_digest, now_secs, rc4, STD_ALPHABET};

/// Alfabeto próprio do X-Bogus.
pub const ALPHABET: &[u8; 65] =
    b"Dkdpgh4ZKsQB80/Mfvw36XI1R25-WUAlEi7NLboqYTOPuzmFjJnryx9HVGcaStCe=";

/// Constante que o site mistura ao sal (muda quando o TikTok muda a versão).
pub const MAGIC: u64 = 536_919_696;

/// Chave de RC4 usada no user agent.
const UA_KEY: [u8; 3] = [0, 1, 14];

/// Ajustes do gerador.
#[derive(Debug, Clone, Copy)]
pub struct XBogusConfig {
    /// Constante misturada ao sal.
    pub magic: u64,
    /// Relógio em segundos. `None` usa a hora atual; fixe para testes.
    pub timestamp: Option<u64>,
}

impl Default for XBogusConfig {
    fn default() -> Self {
        Self {
            magic: MAGIC,
            timestamp: None,
        }
    }
}

/// Assinatura X-Bogus para uma query string.
///
/// `query` é exatamente o que vai na URL (sem o `&X-Bogus=`); `user_agent` é o
/// mesmo do cabeçalho da requisição.
pub fn x_bogus(query: &str, user_agent: &str, config: &XBogusConfig) -> String {
    x_bogus_with_body(query, "", user_agent, config)
}

/// Igual a [`x_bogus`], mas assina também o corpo da requisição (`data`).
pub fn x_bogus_with_body(
    query: &str,
    body: &str,
    user_agent: &str,
    config: &XBogusConfig,
) -> String {
    let timestamp = config.timestamp.unwrap_or_else(now_secs);
    let magic = config.magic;

    let params = md5_digest(&md5_digest(query.as_bytes()));
    let data = md5_digest(&md5_digest(body.as_bytes()));
    let ua = {
        let ciphered = rc4(&UA_KEY, user_agent.as_bytes());
        md5_digest(base64(STD_ALPHABET, &ciphered).as_bytes())
    };

    let mut salt: Vec<u8> = Vec::with_capacity(22);
    salt.push(64);
    salt.push(0);
    salt.push(1);
    salt.push(14);
    salt.push(params[14]);
    salt.push(params[15]);
    salt.push(data[14]);
    salt.push(data[15]);
    salt.push(ua[14]);
    salt.push(ua[15]);
    salt.extend_from_slice(&[
        (timestamp >> 24) as u8,
        (timestamp >> 16) as u8,
        (timestamp >> 8) as u8,
        timestamp as u8,
        (magic >> 24) as u8,
        (magic >> 16) as u8,
        (magic >> 8) as u8,
        magic as u8,
    ]);

    // XOR de verificação: começa em 64 e passa por tudo menos a constante fixa
    // do começo (que entra como 0, 1 e 14) e termina com 0xFF no sal.
    let mut checksum = 64u8;
    for &b in &salt[1..] {
        checksum ^= b;
    }
    salt.push(checksum);
    salt.push(0xFF);

    // O embaralhamento do site (posições ímpares e depois pares, intercaladas
    // de novo) devolve exatamente os 19 primeiros bytes do sal, em ordem.
    let scrambled = &salt[..19];

    let ciphered = rc4(&[0xFF], scrambled);
    let mut payload = Vec::with_capacity(21);
    payload.push(0x02);
    payload.push(0xFF);
    payload.extend_from_slice(&ciphered);
    base64(ALPHABET, &payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

    #[test]
    fn formato_do_token() {
        let token = x_bogus("aid=1988&room_id=1", UA, &XBogusConfig::default());
        assert_eq!(token.len(), 28);
        assert!(token.starts_with("DFS"));
    }

    #[test]
    fn vetores_conhecidos() {
        let q1 = "aid=1988&app_name=tiktok_web&device_platform=web&room_id=7351234567890123456&cursor=&internal_ext=";
        let q2 = "aid=1988&app_name=tiktok_web&browser_language=en-US&browser_name=Mozilla&room_id=1234567890&version_code=270000";

        let cfg = XBogusConfig {
            timestamp: Some(1_700_000_000),
            ..Default::default()
        };
        assert_eq!(x_bogus(q1, UA, &cfg), "DFSzswVOSQtANtyetmWx-e9WX7rE");

        let cfg = XBogusConfig {
            timestamp: Some(1_755_000_000),
            ..Default::default()
        };
        assert_eq!(x_bogus(q2, UA, &cfg), "DFSzswVOyK2ANtyeCneYPe9WX7jJ");
    }

    #[test]
    fn muda_com_a_query_e_com_o_relogio() {
        let cfg = XBogusConfig::default();
        let a = x_bogus("aid=1988&room_id=1", UA, &cfg);
        let b = x_bogus("aid=1988&room_id=2", UA, &cfg);
        assert_ne!(a, b);
        let old = x_bogus(
            "aid=1988&room_id=1",
            UA,
            &XBogusConfig {
                timestamp: Some(1_600_000_000),
                ..Default::default()
            },
        );
        assert_ne!(a, old);
    }
}
