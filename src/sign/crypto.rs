//! Blocos de construção dos assinadores nativos: MD5, RC4 e as variações de
//! base64 que o site usa. Tudo aqui é determinístico e sem dependência de rede.

use md5::{Digest, Md5};

/// Alfabeto base64 padrão (o `=` no fim serve de preenchimento).
pub const STD_ALPHABET: &[u8; 65] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";

/// Digest MD5 em bytes.
pub fn md5_digest(input: &[u8]) -> [u8; 16] {
    let mut hasher = Md5::new();
    hasher.update(input);
    hasher.finalize().into()
}

/// Digest MD5 em hexadecimal minúsculo.
pub fn md5_hex(input: &[u8]) -> String {
    hex(&md5_digest(input))
}

/// Converte bytes para hexadecimal minúsculo.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

/// RC4 clássico. A chave vazia gera só o keystream (usada nos testes).
pub fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: [u8; 256] = [0; 256];
    for (i, slot) in s.iter_mut().enumerate() {
        *slot = i as u8;
    }
    let key = if key.is_empty() { &[0u8][..] } else { key };
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + s[i] as usize + key[i % key.len()] as usize) & 0xff;
        s.swap(i, j);
    }
    let mut out = Vec::with_capacity(data.len());
    let (mut i, mut j) = (0usize, 0usize);
    for &byte in data {
        i = (i + 1) & 0xff;
        j = (j + s[i] as usize) & 0xff;
        s.swap(i, j);
        let k = s[(s[i] as usize + s[j] as usize) & 0xff];
        out.push(byte ^ k);
    }
    out
}

/// Base64 com alfabeto de 65 posições, onde a posição 64 é o preenchimento.
pub fn base64(table: &[u8; 65], data: &[u8]) -> String {
    let pad = table[64];
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = ((chunk[0] as u32) << 16)
            | ((chunk.get(1).copied().unwrap_or(0) as u32) << 8)
            | chunk.get(2).copied().unwrap_or(0) as u32;
        out.push(table[((n >> 18) & 63) as usize] as char);
        out.push(table[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            table[((n >> 6) & 63) as usize] as char
        } else {
            pad as char
        });
        out.push(if chunk.len() > 2 {
            table[(n & 63) as usize] as char
        } else {
            pad as char
        });
    }
    out
}

/// Base64 só com blocos cheios: o que sobra no fim é descartado.
pub fn base64_blocks(table: &[u8; 65], data: &[u8]) -> String {
    let full = data.len() / 3 * 3;
    let mut out = String::with_capacity(full / 3 * 4);
    for chunk in data[..full].chunks_exact(3) {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | chunk[2] as u32;
        out.push(table[((n >> 18) & 63) as usize] as char);
        out.push(table[((n >> 12) & 63) as usize] as char);
        out.push(table[((n >> 6) & 63) as usize] as char);
        out.push(table[(n & 63) as usize] as char);
    }
    out
}

/// Primeiros 4 bytes da string, lidos como inteiro big-endian.
pub fn big_endian_prefix(value: &str) -> u32 {
    let mut acc = 0u32;
    for &b in value.as_bytes().iter().take(4) {
        acc = (acc << 8) | b as u32;
    }
    acc
}

/// Inteiro em 2 bytes quando cabe, senão em 4 bytes (big-endian).
pub fn compact_bytes(value: u32) -> Vec<u8> {
    if value < 255 * 255 {
        vec![(value >> 8) as u8, value as u8]
    } else {
        value.to_be_bytes().to_vec()
    }
}

/// Segundos desde a época Unix.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Milissegundos desde a época Unix.
pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_conhecidos() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn rc4_conhecido() {
        // Vetor clássico da RFC 6229 (key "Key", plaintext "Plaintext").
        let out = rc4(b"Key", b"Plaintext");
        assert_eq!(out, b"\xBB\xF3\x16\xE8\xD9\x40\xAF\x0A\xD3".to_vec());
    }

    #[test]
    fn base64_com_padding() {
        assert_eq!(base64(STD_ALPHABET, b""), "");
        assert_eq!(base64(STD_ALPHABET, b"f"), "Zg==");
        assert_eq!(base64(STD_ALPHABET, b"fo"), "Zm8=");
        assert_eq!(base64(STD_ALPHABET, b"foo"), "Zm9v");
        assert_eq!(base64_blocks(STD_ALPHABET, b"foob"), "Zm9v");
    }
}
