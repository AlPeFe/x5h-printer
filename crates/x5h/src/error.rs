//! Crate error type.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Image(String),
    Bluetooth(String),
    Protocol(String),
    Config(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "error de E/S: {e}"),
            Error::Image(e) => write!(f, "error de imagen: {e}"),
            Error::Bluetooth(e) => write!(f, "error de Bluetooth: {e}"),
            Error::Protocol(e) => write!(f, "error de protocolo: {e}"),
            Error::Config(e) => write!(f, "error de configuración: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Error::Io(value)
    }
}

impl From<image::ImageError> for Error {
    fn from(value: image::ImageError) -> Self {
        Error::Image(value.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
