//! Client side of the control protocol, over any byte stream.

use std::fmt;
use std::io;

use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, BufReader, ReadHalf, WriteHalf};

use crate::framing::{LineError, read_line, write_line};
use crate::protocol::{
    ActivityEntry, Command, ErrorCode, EventLine, Outcome, PROTOCOL_VERSION, Request, Response,
};

#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    /// The daemon closed the connection or sent something unexpected.
    Protocol(String),
    /// The daemon answered with an error.
    Daemon {
        code: ErrorCode,
        message: String,
    },
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "koneksi ke daemon: {e}"),
            Self::Protocol(message) => write!(f, "jawaban daemon tidak dimengerti: {message}"),
            Self::Daemon { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<LineError> for ClientError {
    fn from(e: LineError) -> Self {
        match e {
            LineError::Io(e) => Self::Io(e),
            LineError::TooLong => Self::Protocol(e.to_string()),
        }
    }
}

/// A connection that has completed `hello`.
pub struct Client<S> {
    reader: BufReader<ReadHalf<S>>,
    writer: WriteHalf<S>,
    next_id: u64,
}

impl<S> Client<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    /// Sends `hello` with the daemon's secret.
    pub async fn connect(stream: S, secret: &str) -> Result<Self, ClientError> {
        let (reader, writer) = tokio::io::split(stream);
        let mut client = Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
        };
        let _: Value = client
            .call(Command::Hello {
                protocol: PROTOCOL_VERSION,
                secret: secret.to_string(),
            })
            .await?;
        Ok(client)
    }

    /// Sends a command and waits for its answer.
    pub async fn call<T: DeserializeOwned>(&mut self, command: Command) -> Result<T, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        write_line(&mut self.writer, &Request { id, command }).await?;
        loop {
            let Some(line) = read_line(&mut self.reader).await? else {
                return Err(ClientError::Protocol("koneksi ditutup".into()));
            };
            let value: Value =
                serde_json::from_slice(&line).map_err(|e| ClientError::Protocol(e.to_string()))?;
            if value.get("event").is_some() {
                continue;
            }
            let response: Response =
                serde_json::from_value(value).map_err(|e| ClientError::Protocol(e.to_string()))?;
            if response.id != id {
                continue;
            }
            return match response.outcome {
                Outcome::Ok(result) => {
                    serde_json::from_value(result).map_err(|e| ClientError::Protocol(e.to_string()))
                }
                Outcome::Error(body) => Err(ClientError::Daemon {
                    code: body.code,
                    message: body.message,
                }),
            };
        }
    }

    /// After `subscribe`: the next event, or `None` when the daemon closes.
    pub async fn next_event(&mut self) -> Result<Option<ActivityEntry>, ClientError> {
        loop {
            let Some(line) = read_line(&mut self.reader).await? else {
                return Ok(None);
            };
            if let Ok(event) = serde_json::from_slice::<EventLine>(&line) {
                return Ok(Some(event.event));
            }
        }
    }
}
