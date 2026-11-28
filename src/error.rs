use std::io;
use std::path::PathBuf;

/// Recoverable product error. Display strings are intended for CLI/GUI users.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Message(String),

    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("HTTP {status} from {url}: {detail}")]
    Http {
        status: u16,
        url: String,
        detail: String,
    },

    #[error("transport error talking to {url}: {detail}")]
    Transport { url: String, detail: String },

    #[error("the scanner response could not be parsed: {0}")]
    Protocol(String),

    #[error("no usable scan protocol on {host} (tried eSCL ScanJobs and HP SOAP on port {soap_port})")]
    NoScanProtocol { host: String, soap_port: u16 },

    #[error("device '{0}' is not in the local device list; run `hp-m177 add` or `hp-m177 discover`")]
    UnknownDevice(String),

    #[error("scan job timed out after {0:?}")]
    Timeout(std::time::Duration),

    /// Another computer's job (or the MFP's own copy/scan) holds the scanner.
    #[error("the scanner is busy with another job; try again when it is idle ({0})")]
    ScannerBusy(String),

    #[error("ADF is empty")]
    AdfEmpty,

    #[error("could not write {path}: {detail}")]
    Output { path: PathBuf, detail: String },

    #[error("invalid scan request: {0}")]
    InvalidRequest(String),

    #[error("{0}")]
    Json(#[from] serde_json::Error),
}

impl Error {
    /// The TCP connect itself timed out: nothing answered the SYN (host not
    /// reachable yet). A refused connect or a stalled answer is not this.
    pub fn is_connect_timeout(&self) -> bool {
        match self {
            Self::Transport { detail, .. } => {
                let d = detail.to_ascii_lowercase();
                d.contains("connect") && d.contains("timed out")
            }
            _ => false,
        }
    }

    pub fn msg(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }

    pub fn protocol(text: impl Into<String>) -> Self {
        Self::Protocol(text.into())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
