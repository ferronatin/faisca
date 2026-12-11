//! # Faísca ⚡
//!
//! Biblioteca extremamente rápida para receber eventos do TikTok LIVE
//! (presentes, chat, curtidas, entradas, seguidores) com **contagem exata de
//! presentes**: some o `delta` de cada [`GiftEvent`] e você tem o número certo,
//! sem contar combo em dobro, sem duplicatas, sem presentes antigos do histórico.
//!
//! ```no_run
//! # #[cfg(feature = "client")]
//! # async fn exemplo() -> faisca::Result<()> {
//! use faisca::{Event, LiveClient};
//!
//! let mut live = LiveClient::builder("usuario").build()?.connect().await?;
//! while let Some(ev) = live.recv().await {
//!     if let Event::Gift(g) = ev {
//!         println!("{} mandou +{} {} (total {})", g.user.unique_id, g.delta, g.gift.name, g.total);
//!     }
//! }
//! # Ok(()) }
//! ```
//!
//! Sem a feature `client`, só o núcleo de decodificação é compilado
//! ([`Decoder`], [`frame`], [`GiftTracker`]), sem tokio nem rede.
//!
//! > A Faísca não é oficial: o TikTok não oferece API para lives. Ela usa o mesmo
//! > protocolo interno do site, então use com responsabilidade.

#![forbid(unsafe_code)]
#![warn(missing_debug_implementations)]

pub mod decoder;
pub mod dedup;
pub mod error;
pub mod events;
pub mod frame;
pub mod gift;
pub mod proto;

#[cfg(feature = "browser")]
pub mod browser;
#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "client")]
pub mod room;
#[cfg(feature = "client")]
pub mod sign;

pub use decoder::{Decoder, DecoderConfig, DecoderStats, EventFilter};
pub use error::{Error, Result};
pub use events::*;
pub use gift::{GiftInput, GiftStats, GiftTracker, GiftTrackerConfig};

#[cfg(feature = "browser")]
pub use browser::BrowserOptions;
#[cfg(feature = "client")]
pub use client::{LiveClient, LiveClientBuilder, LiveConnection};
#[cfg(feature = "native")]
pub use sign::{
    x_bogus, x_bogus_with_body, x_gnarly, GnarlyVersion, NativeConfig, NativeSigner, XBogusConfig,
    XGnarlyConfig,
};
#[cfg(feature = "client")]
pub use sign::{EulerSigner, SignedConnection, Signer};

/// Limpa o usuário: aceita `usuario`, `@usuario` ou a URL completa da live.
pub fn normalize_unique_id(input: &str) -> Result<String> {
    let mut s = input.trim();
    for prefix in ["https://", "http://"] {
        s = s.strip_prefix(prefix).unwrap_or(s);
    }
    for prefix in ["www.tiktok.com/", "m.tiktok.com/", "tiktok.com/"] {
        s = s.strip_prefix(prefix).unwrap_or(s);
    }
    let s = s.split(['?', '#']).next().unwrap_or("");
    let s = s.trim_end_matches('/');
    let s = s.strip_suffix("/live").unwrap_or(s);
    let s = s.trim_start_matches('@');
    let ok = !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    if ok {
        Ok(s.to_owned())
    } else {
        Err(Error::InvalidUser(input.to_owned()))
    }
}
