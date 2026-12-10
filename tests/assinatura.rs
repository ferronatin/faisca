//! Assinatura nativa, de fora da biblioteca.
//!
//! Os vetores foram gerados com uma implementação de referência, com relógio e
//! sementes fixos, então qualquer mudança no algoritmo quebra aqui antes de
//! quebrar em produção.

#![cfg(feature = "native")]

use faisca::{x_bogus, x_bogus_with_body, x_gnarly, GnarlyVersion, XBogusConfig, XGnarlyConfig};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const Q1: &str = "aid=1988&app_name=tiktok_web&device_platform=web&room_id=7351234567890123456&cursor=&internal_ext=";
const Q2: &str = "aid=1988&app_name=tiktok_web&browser_language=en-US&browser_name=Mozilla&room_id=1234567890&version_code=270000";

#[test]
fn x_bogus_bate_com_a_referencia() {
    let token = x_bogus(
        Q1,
        UA,
        &XBogusConfig {
            timestamp: Some(1_700_000_000),
            ..Default::default()
        },
    );
    assert_eq!(token, "DFSzswVOSQtANtyetmWx-e9WX7rE");
}

#[test]
fn x_bogus_assina_o_corpo() {
    let config = XBogusConfig {
        timestamp: Some(1_700_000_000),
        ..Default::default()
    };
    assert_ne!(
        x_bogus(Q1, UA, &config),
        x_bogus_with_body(Q1, "a=1&b=2", UA, &config)
    );
}

#[test]
fn x_gnarly_bate_com_a_referencia() {
    let token = x_gnarly(
        Q2,
        "a=1&b=2",
        UA,
        &XGnarlyConfig {
            timestamp_ms: Some(1_755_000_000_000),
            seeds: Some([7, 4_000_000_000, 123_456_789]),
            version: GnarlyVersion::V5_1_2,
            ..Default::default()
        },
    );
    assert_eq!(
        token,
        "Mcqtu-OUiJhS-O7CiDO2LsiN-M4/tHaBy1jY4/926/UsKqhaI7kVUWzEukkNDCcfhh5vhdaInJE6YsNlod6qmXZmZIq5rLFkevNM/0pwsHev6dbWlEBqtcbyog9Xor/JIGj-VFdu5yi/U5Gkv9rNimvnZya7bHt8PE09h8fOFKcHxVsVdf8Zw2SSBdOpupW/IHO6jayeGmavHXXfq7Q4vt/KRdhoHMvrVAunLEP56BGq/wefNTzNKoTSjZp/4zFDpP2AaG4dB47fQNC5dTa/3E7Icqs2cT8AxWaVg1JHQ/e2"
    );
}

#[test]
fn versao_muda_o_token() {
    let base = XGnarlyConfig {
        timestamp_ms: Some(1_700_000_000_000),
        seeds: Some([1, 2, 3]),
        ..Default::default()
    };
    let v11 = XGnarlyConfig {
        version: GnarlyVersion::V5_1_1,
        ..base
    };
    let v12 = XGnarlyConfig {
        version: GnarlyVersion::V5_1_2,
        ..base
    };
    assert_ne!(x_gnarly(Q1, "", UA, &v11), x_gnarly(Q1, "", UA, &v12));
}

#[test]
fn relogio_e_semente_controlam_o_resultado() {
    let a = XGnarlyConfig {
        timestamp_ms: Some(1_700_000_000_000),
        seeds: Some([1, 2, 3]),
        ..Default::default()
    };
    let b = XGnarlyConfig {
        timestamp_ms: Some(1_700_000_001_000),
        ..a
    };
    assert_ne!(x_gnarly(Q1, "", UA, &a), x_gnarly(Q1, "", UA, &b));
    assert_eq!(x_gnarly(Q1, "", UA, &a), x_gnarly(Q1, "", UA, &a));
}
