//! Line framing: one JSON value per `\n`-terminated line, with a size cap.

use std::fmt;
use std::io;

use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Longest accepted line, without the newline.
pub const MAX_LINE: usize = 64 * 1024;

#[derive(Debug)]
pub enum LineError {
    Io(io::Error),
    /// The peer sent more than [`MAX_LINE`] bytes without a newline.
    TooLong,
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::TooLong => write!(f, "baris lebih dari {MAX_LINE} byte"),
        }
    }
}

impl std::error::Error for LineError {}

/// Reads one line. `Ok(None)` when the stream ends (also in the middle of a
/// line: a partial line is never acted on).
pub async fn read_line<R>(reader: &mut R) -> Result<Option<Vec<u8>>, LineError>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    let mut limited = (&mut *reader).take(MAX_LINE as u64 + 1);
    let read = limited
        .read_until(b'\n', &mut line)
        .await
        .map_err(LineError::Io)?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return if line.len() > MAX_LINE {
            Err(LineError::TooLong)
        } else {
            Ok(None)
        };
    }
    line.pop();
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(Some(line))
}

/// Writes `value` as one line and flushes.
pub async fn write_line<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize + ?Sized,
{
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use tokio::io::BufReader;

    use super::*;

    async fn lines(input: &[u8]) -> Vec<Result<Option<Vec<u8>>, String>> {
        let mut reader = BufReader::new(input);
        let mut out = Vec::new();
        loop {
            let next = read_line(&mut reader).await.map_err(|e| e.to_string());
            let stop = !matches!(next, Ok(Some(_)));
            out.push(next);
            if stop {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn splits_lines_and_drops_partial_tail() {
        let got = lines(b"{\"a\":1}\n\r\nsisa tanpa newline").await;
        assert_eq!(
            got,
            vec![
                Ok(Some(b"{\"a\":1}".to_vec())),
                Ok(Some(Vec::new())),
                Ok(None)
            ]
        );
        assert_eq!(lines(b"").await, vec![Ok(None)]);
    }

    #[tokio::test]
    async fn enforces_the_size_cap() {
        let mut exact = vec![b'x'; MAX_LINE];
        exact.push(b'\n');
        assert_eq!(lines(&exact).await[0], Ok(Some(vec![b'x'; MAX_LINE])));

        let too_long = vec![b'x'; MAX_LINE + 1];
        assert!(lines(&too_long).await[0].is_err());
        let mut too_long_with_newline = vec![b'x'; MAX_LINE + 5];
        too_long_with_newline.push(b'\n');
        assert!(lines(&too_long_with_newline).await[0].is_err());
    }

    #[tokio::test]
    async fn write_then_read_round_trip() {
        let (mut a, b) = tokio::io::duplex(1024);
        write_line(&mut a, &serde_json::json!({"halo": "dunia"}))
            .await
            .unwrap();
        drop(a);
        let mut reader = BufReader::new(b);
        let line = read_line(&mut reader).await.unwrap().unwrap();
        assert_eq!(line, br#"{"halo":"dunia"}"#);
        assert!(read_line(&mut reader).await.unwrap().is_none());
    }
}
