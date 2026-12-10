//! Erros da Faísca.

/// Tudo que pode dar errado.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("protobuf inválido: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error("falha ao descompactar gzip: {0}")]
    Gzip(std::io::Error),
    #[error("payload descompactado passou do limite de {0} bytes")]
    TooLarge(usize),
    #[error("usuário inválido: {0:?}")]
    InvalidUser(String),
    #[error("o usuário não está ao vivo")]
    UserOffline,
    #[error("servidor de assinatura: {0}")]
    Sign(String),
    #[error("limite de conexões do servidor de assinatura atingido: {0}")]
    RateLimited(String),
    #[error("resposta inesperada: {0}")]
    InvalidResponse(String),
    #[cfg(feature = "client")]
    #[error("HTTP: {0}")]
    Http(#[from] reqwest::Error),
    #[cfg(feature = "client")]
    #[error("WebSocket: {0}")]
    WebSocket(#[from] Box<tokio_tungstenite::tungstenite::Error>),
    #[error("navegador: {0}")]
    Browser(String),
    #[error("tempo esgotado: {0}")]
    Timeout(&'static str),
}

/// Atalho para `Result<T, faisca::Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;
