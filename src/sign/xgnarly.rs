//! X-Gnarly: a assinatura mais nova do site (versão 5.x do SDK).
//!
//! Diferente do X-Bogus, que é um hash curto, o X-Gnarly monta um registro
//! binário com o MD5 da query, do corpo e do user agent, o relógio em
//! milissegundos e a versão do SDK; cifra esse registro com ChaCha em uma
//! chave aleatória embutida no próprio token; e sai com uma base64 de alfabeto
//! trocado, sempre começando em `M`.

use super::crypto::{base64, base64_blocks, big_endian_prefix, compact_bytes, md5_hex, now_millis};

/// Alfabeto próprio do X-Gnarly (65 posições, a última é preenchimento).
pub const ALPHABET: &[u8; 65] =
    b"u09tbS3UvgDEe6r-ZVMXzLpsAohTn7mdINQlW412GqBjfYiyk8JORCF5/xKHwacP=";

/// Constantes do SDK, na mesma ordem (e com os mesmos índices) do código
/// original. A posição importa: cada índice é um parâmetro escondido.
const CRYPTO: [u64; 93] = [
    0xFFFF_FFFF,
    138,
    1_498_001_188,
    211_147_047,
    253,
    0,
    203,
    288,
    9, // 0-8
    1_196_819_126,
    3_212_677_781,
    135,
    263,
    193,
    58,
    18,
    244,
    2_931_180_889,
    240,
    173, // 9-19
    268,
    2_157_053_261,
    261,
    175,
    14,
    5,
    171,
    270,
    156,
    258,
    13,
    15,
    3_732_962_506, // 20-32
    185,
    169,
    2,
    6,
    132,
    162,
    200,
    3,
    160,
    217_618_912,
    62,
    2_517_678_443,
    44,
    164, // 33-46
    4,
    96,
    183,
    2_903_579_748,
    3_863_347_763,
    119,
    181,
    10,
    190,
    8,
    2_654_435_769,
    259, // 47-58
    104,
    230,
    128,
    2_633_865_432,
    225,
    1,
    257,
    143,
    179,
    16,
    600_974_999,
    185_100_057, // 59-70
    32,
    188,
    53,
    2_718_276_124,
    177,
    196,
    4_294_967_296,
    147,
    117,
    17,
    49,
    7,
    28,
    12, // 71-84
    266,
    216,
    11,
    0,
    45,
    166,
    247,
    1_451_689_750, // 85-92
];

/// Palavras iniciais do ChaCha.
const CHACHA_SEED: [u32; 4] = [
    CRYPTO[9] as u32,
    CRYPTO[69] as u32,
    CRYPTO[51] as u32,
    CRYPTO[92] as u32,
];

/// Versão do SDK que o site usa. A versão entra no registro e muda o rótulo
/// interno que vai junto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GnarlyVersion {
    V5_1_0,
    V5_1_1,
    V5_1_2,
    /// Formato atual do site: 17 campos, incluindo contadores e dois inteiros
    /// aleatórios. O `X-Bogus` deixou de existir e vai como o literal `1`.
    V5_3_3,
}

impl GnarlyVersion {
    /// Texto que vai no campo 9.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V5_1_0 => "5.1.0",
            Self::V5_1_1 => "5.1.1",
            Self::V5_1_2 => "5.1.2",
            Self::V5_3_3 => "5.3.3",
        }
    }

    /// Rótulo do campo 10 nos formatos antigos (`None` na 5.1.0, que não
    /// manda esse campo).
    fn build_tag(self) -> Option<&'static str> {
        match self {
            Self::V5_1_0 => None,
            Self::V5_1_1 => Some("1.0.0.314"),
            Self::V5_1_2 => Some("1.0.0.316"),
            Self::V5_3_3 => None,
        }
    }

    /// `true` no formato de 17 campos (5.1.3 em diante).
    pub fn is_current(self) -> bool {
        matches!(self, Self::V5_3_3)
    }
}

/// Ajustes do gerador.
#[derive(Debug, Clone, Copy)]
pub struct XGnarlyConfig {
    /// Valor de "canvas" que o site manda (campo 7).
    pub canvas_value: u32,
    pub version: GnarlyVersion,
    /// Classe do endpoint (campo 2). 14 é o valor do `webcast/im/fetch`; 12
    /// aparece em APIs de conta e 4 em `/api/post/...`.
    pub ubcode: u32,
    /// Versão do `webmssdk` anunciada no campo 10 (só no formato atual).
    pub sdk_version: &'static str,
    /// Contadores de requisições (campos 12 e 13). O site manda um valor por
    /// aba (pode passar de 30); o TikTok parece checar só se faz sentido, não
    /// o número exato.
    pub counters: (u32, u32),
    /// Relógio em milissegundos. `None` usa a hora atual.
    pub timestamp_ms: Option<u64>,
    /// Sementes do gerador, só para reproduzir um token em teste.
    pub seeds: Option<[u32; 3]>,
}

impl Default for XGnarlyConfig {
    fn default() -> Self {
        Self {
            canvas_value: 1_938_040_196,
            version: GnarlyVersion::V5_3_3,
            ubcode: 14,
            sdk_version: "1.0.0.422",
            counters: (9, 10),
            timestamp_ms: None,
            seeds: None,
        }
    }
}

enum Field {
    Int(u32),
    Str(String),
}

/// Assinatura X-Gnarly para uma query string.
pub fn x_gnarly(query: &str, body: &str, user_agent: &str, config: &XGnarlyConfig) -> String {
    let timestamp_ms = config.timestamp_ms.unwrap_or_else(now_millis);
    let current = config.version.is_current();

    // Chave e rodadas saem do gerador do SDK. No formato atual ele também
    // fornece os três inteiros aleatórios dos campos 14, 15 e 16.
    let mut prng = GnarlyPrng::new(timestamp_ms, config.seeds);
    let mut key_words = [0u32; 12];
    let mut key_bytes: Vec<u8> = Vec::with_capacity(48);
    let mut rounds = 0u32;
    for word in key_words.iter_mut() {
        let value = prng.next_word();
        *word = value;
        rounds = (rounds + (value & 15)) & 15;
        key_bytes.extend_from_slice(&value.to_le_bytes());
    }
    let rounds = rounds + 5;

    let mut fields: Vec<(u8, Field)> = Vec::with_capacity(17);
    if current {
        // Formato de 17 campos do webmssdk 5.3.x. O campo 1 virou a
        // constante 65, o 2 é a classe do endpoint e o 10 é a versão do SDK.
        let low16 = prng.next_word() & 0xFFFF;
        let random_15 = prng.next_word();
        let random_16 = prng.next_word();
        fields.push((1, Field::Int(65)));
        fields.push((2, Field::Int(config.ubcode)));
        fields.push((3, Field::Str(md5_hex(query.as_bytes()))));
        fields.push((4, Field::Str(md5_hex(body.as_bytes()))));
        fields.push((5, Field::Str(md5_hex(user_agent.as_bytes()))));
        fields.push((6, Field::Int((timestamp_ms / 1000) as u32)));
        fields.push((7, Field::Int(config.canvas_value)));
        fields.push((8, Field::Int((timestamp_ms % 2_147_483_648) as u32)));
        fields.push((9, Field::Str(config.version.as_str().to_owned())));
        fields.push((10, Field::Str(config.sdk_version.to_owned())));
        fields.push((11, Field::Int(1)));
        fields.push((12, Field::Int(config.counters.0)));
        fields.push((13, Field::Int(config.counters.1)));
        fields.push((14, Field::Int((65 << 16) | low16)));
        fields.push((15, Field::Int(random_15)));
        fields.push((16, Field::Int(random_16)));
    } else {
        fields.push((1, Field::Int(1)));
        fields.push((2, Field::Int(14)));
        fields.push((3, Field::Str(md5_hex(query.as_bytes()))));
        fields.push((4, Field::Str(md5_hex(body.as_bytes()))));
        fields.push((5, Field::Str(md5_hex(user_agent.as_bytes()))));
        fields.push((6, Field::Int((timestamp_ms / 1000) as u32)));
        fields.push((7, Field::Int(config.canvas_value)));
        fields.push((8, Field::Int((timestamp_ms % 2_147_483_648) as u32)));
        fields.push((9, Field::Str(config.version.as_str().to_owned())));

        if let Some(tag) = config.version.build_tag() {
            fields.push((10, Field::Str(tag.to_owned())));
            fields.push((11, Field::Int(1)));
            let mut checksum = 0u32;
            for (_, value) in &fields {
                checksum ^= match value {
                    Field::Int(n) => *n,
                    Field::Str(s) => big_endian_prefix(s),
                };
            }
            fields.push((12, Field::Int(checksum)));
        }
    }

    // XOR só dos campos inteiros, e esse valor entra como campo 0 no fim.
    let mut final_checksum = 0u32;
    for (_, value) in &fields {
        if let Field::Int(n) = value {
            final_checksum ^= *n;
        }
    }
    fields.push((0, Field::Int(final_checksum)));

    let mut payload: Vec<u8> = Vec::with_capacity(200);
    payload.push(fields.len() as u8);
    for (key, value) in &fields {
        payload.push(*key);
        let bytes = match value {
            Field::Int(n) => {
                if current {
                    minimal_bytes(*n)
                } else {
                    compact_bytes(*n)
                }
            }
            Field::Str(s) => s.as_bytes().to_vec(),
        };
        if current {
            payload.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        } else {
            payload.extend(compact_bytes(bytes.len() as u32));
        }
        payload.extend(bytes);
    }

    let mut state = [0u32; 16];
    state[..4].copy_from_slice(&CHACHA_SEED);
    state[4..].copy_from_slice(&key_words);
    let mut encrypted = payload;
    chacha_encrypt(&state, rounds, &mut encrypted);

    let modulus = encrypted.len() + 1;
    let mut position = 0usize;
    for byte in &key_bytes {
        position = (position + *byte as usize) % modulus;
    }
    for byte in &encrypted {
        position = (position + *byte as usize) % modulus;
    }

    let mut assembled = Vec::with_capacity(1 + encrypted.len() + key_bytes.len());
    assembled.push((1u8 << 6) ^ (1u8 << 3) ^ 3);
    assembled.extend_from_slice(&encrypted[..position]);
    assembled.extend_from_slice(&key_bytes);
    assembled.extend_from_slice(&encrypted[position..]);

    if current {
        base64(ALPHABET, &assembled)
    } else {
        // A referência antiga descartava o resto; mantido para não mudar os
        // vetores já publicados.
        base64_blocks(ALPHABET, &assembled)
    }
}

/// Inteiro em big-endian com o menor número de bytes possível (0 vira `[0]`).
fn minimal_bytes(value: u32) -> Vec<u8> {
    if value == 0 {
        return vec![0];
    }
    let bytes = value.to_be_bytes();
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(3);
    bytes[start..].to_vec()
}

// ------------------------------------------------------------- ChaCha + PRNG

fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(7);
}

fn chacha_block(initial: &[u32; 16], rounds: u32) -> [u32; 16] {
    let mut state = *initial;
    let mut done = 0;
    while done < rounds {
        quarter_round(&mut state, 0, 4, 8, 12);
        quarter_round(&mut state, 1, 5, 9, 13);
        quarter_round(&mut state, 2, 6, 10, 14);
        quarter_round(&mut state, 3, 7, 11, 15);
        done += 1;
        if done >= rounds {
            break;
        }
        quarter_round(&mut state, 0, 5, 10, 15);
        quarter_round(&mut state, 1, 6, 11, 12);
        quarter_round(&mut state, 2, 7, 12, 13);
        quarter_round(&mut state, 3, 4, 13, 14);
        done += 1;
    }
    for (slot, &start) in state.iter_mut().zip(initial.iter()) {
        *slot = slot.wrapping_add(start);
    }
    state
}

fn chacha_encrypt(key_words: &[u32; 16], rounds: u32, data: &mut [u8]) {
    let full_words = data.len() / 4;
    let tail = data.len() % 4;
    let total_words = data.len().div_ceil(4);

    let mut words = vec![0u32; total_words];
    for i in 0..full_words {
        let chunk = &data[i * 4..i * 4 + 4];
        words[i] = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    if tail > 0 {
        let base = 4 * full_words;
        let mut partial = 0u32;
        for offset in 0..tail {
            partial |= (data[base + offset] as u32) << (8 * offset);
        }
        words[full_words] = partial;
    }

    let mut state = *key_words;
    let mut offset = 0usize;
    while offset + 16 < words.len() {
        let keystream = chacha_block(&state, rounds);
        state[12] = state[12].wrapping_add(1);
        for k in 0..16 {
            words[offset + k] ^= keystream[k];
        }
        offset += 16;
    }
    let remaining = words.len() - offset;
    let keystream = chacha_block(&state, rounds);
    for k in 0..remaining {
        words[offset + k] ^= keystream[k];
    }

    for i in 0..full_words {
        data[i * 4..i * 4 + 4].copy_from_slice(&words[i].to_le_bytes());
    }
    if tail > 0 {
        let word = words[full_words];
        let base = 4 * full_words;
        for offset in 0..tail {
            data[base + offset] = (word >> (8 * offset)) as u8;
        }
    }
}

/// Gerador que o SDK usa para as palavras da chave: ChaCha de 8 rodadas
/// consumido como números de 32 bits.
struct GnarlyPrng {
    state: [u32; 16],
    index: usize,
}

impl GnarlyPrng {
    fn new(timestamp_ms: u64, seeds: Option<[u32; 3]>) -> Self {
        let seeds =
            seeds.unwrap_or_else(|| [fastrand::u32(..), fastrand::u32(..), fastrand::u32(..)]);
        let state = [
            CRYPTO[44] as u32,
            CRYPTO[74] as u32,
            CRYPTO[10] as u32,
            CRYPTO[62] as u32,
            CRYPTO[42] as u32,
            CRYPTO[17] as u32,
            CRYPTO[2] as u32,
            CRYPTO[21] as u32,
            CRYPTO[3] as u32,
            CRYPTO[70] as u32,
            CRYPTO[50] as u32,
            CRYPTO[32] as u32,
            timestamp_ms as u32,
            seeds[0],
            seeds[1],
            seeds[2],
        ];
        Self {
            state,
            index: CRYPTO[88] as usize,
        }
    }

    fn next_word(&mut self) -> u32 {
        let block = chacha_block(&self.state, 8);
        let low = block[self.index];
        let high = (block[self.index + 8] & 0xFFFF_FFF0) >> 11;
        let value = (low as f64 + 4_294_967_296.0 * high as f64) / 9_007_199_254_740_992.0;
        if self.index == 7 {
            self.state[12] = self.state[12].wrapping_add(1);
            self.index = 0;
        } else {
            self.index += 1;
        }
        (value * 4_294_967_296.0) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
    const Q1: &str = "aid=1988&app_name=tiktok_web&device_platform=web&room_id=7351234567890123456&cursor=&internal_ext=";
    const Q2: &str = "aid=1988&app_name=tiktok_web&browser_language=en-US&browser_name=Mozilla&room_id=1234567890&version_code=270000";

    fn cfg(ts_ms: u64, seeds: [u32; 3], version: GnarlyVersion) -> XGnarlyConfig {
        XGnarlyConfig {
            timestamp_ms: Some(ts_ms),
            seeds: Some(seeds),
            version,
            ..Default::default()
        }
    }

    #[test]
    fn vetor_v512() {
        let token = x_gnarly(
            Q1,
            "",
            UA,
            &cfg(1_700_000_000_000, [111, 222, 333], GnarlyVersion::V5_1_2),
        );
        assert_eq!(token, "M5wlq8BujkUaDIjTLqjnPYHtqmcEo2DWiAzWgRrMOmC517p1Rx4RXXTJQbxCF-J254sVkj/GFsWmbreO1ghYvbSBUY1PkHthv/vfIAZbbtQJoBEmCrYDrT-wqTK8WSugrTqsWFtOoPhcufi45twy1h4G2s/MRsMRNU-UAEZpdCq6GzsXr6lPD/0b7kAiXNl9bhBVMTNyQlkzUykqx1DxB7Zd0mrigPKxriNBq354352Q3WkLtqK8lHKP4WRbV12tLuQPJ29bdw0IUbSm9yk1ObBnAENxuzHhSU4smu-slKQD");
    }

    #[test]
    fn vetor_v512_com_corpo() {
        let token = x_gnarly(
            Q2,
            "a=1&b=2",
            UA,
            &cfg(
                1_755_000_000_000,
                [7, 4_000_000_000, 123_456_789],
                GnarlyVersion::V5_1_2,
            ),
        );
        assert_eq!(token, "Mcqtu-OUiJhS-O7CiDO2LsiN-M4/tHaBy1jY4/926/UsKqhaI7kVUWzEukkNDCcfhh5vhdaInJE6YsNlod6qmXZmZIq5rLFkevNM/0pwsHev6dbWlEBqtcbyog9Xor/JIGj-VFdu5yi/U5Gkv9rNimvnZya7bHt8PE09h8fOFKcHxVsVdf8Zw2SSBdOpupW/IHO6jayeGmavHXXfq7Q4vt/KRdhoHMvrVAunLEP56BGq/wefNTzNKoTSjZp/4zFDpP2AaG4dB47fQNC5dTa/3E7Icqs2cT8AxWaVg1JHQ/e2");
    }

    #[test]
    fn vetor_v511() {
        let token = x_gnarly(
            Q1,
            "",
            UA,
            &cfg(1_700_000_000_000, [1, 2, 3], GnarlyVersion::V5_1_1),
        );
        assert_eq!(token, "MRqQqUjHgC4tzFFaKiWDHH/9u-ctweScaTey4U3qZE0Z98b4A6tdCu3g1JQqgLcaaFevYgGiNREI7y6n6pllBFXrVnpVwq5vFVzGoGwr9BR97bN8-RXql1bhiiajGRkhWtWiNsetZFcXETAdyMm/u6C/z8k9fudQtJogt8YVWlRlg0wT0LCJ4MVwswDWuPt3OYo5/zCPKp5Km4eTpvqmPjRFo5tx0GZEZoXvIGNGzXKNSJ-7tdYKnZ0VOCHqWse2k15bXsPLS7O/76e2bVNyKUvEUtpfSYdYJ2pLB2d6ZaLS");
    }

    #[test]
    fn formato_do_token() {
        let token = x_gnarly(Q1, "", UA, &XGnarlyConfig::default());
        assert!(token.starts_with('M'));
        assert_eq!(token.len() % 4, 0);
    }

    #[test]
    fn semente_reproduz() {
        let cfg = cfg(1_700_000_000_000, [9, 9, 9], GnarlyVersion::V5_1_2);
        assert_eq!(x_gnarly(Q1, "", UA, &cfg), x_gnarly(Q1, "", UA, &cfg));
    }
}
