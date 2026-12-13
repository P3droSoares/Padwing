//! Padwing wire protocol (see `docs/protocol.md`). Pure data, no I/O.

pub mod control;
pub mod crypto;
pub mod video;
mod wire;

pub use control::Message;

pub const PROTOCOL_VERSION: u16 = 1;
pub const CONTROL_PORT: u16 = 47800;
pub const VIDEO_PORT: u16 = 47801;
pub const SERVICE_TYPE: &str = "_padwing._tcp.local.";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("mensagem truncada")]
    Truncated,
    #[error("texto inválido")]
    BadString,
    #[error("mensagem grande demais ({0} bytes)")]
    TooLarge(usize),
    #[error("pacote inválido")]
    BadPacket,
    #[error("falha de autenticação do vídeo")]
    AuthFailed,
}

pub type Result<T> = std::result::Result<T, ProtoError>;
