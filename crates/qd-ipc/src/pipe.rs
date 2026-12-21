//! Named-pipe transport (Windows).
//!
//! Access control in this version: the pipe has Windows' default security,
//! under which other local users can connect read-only but cannot send
//! commands, and remote clients are rejected. On top of that every client
//! must present the secret from a file in the user's profile. A pipe ACL
//! limited to the owner is planned with the `qd-win` crate (see ADR 0004).

use std::io;
use std::time::Duration;

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};

const ERROR_PIPE_BUSY: i32 = 231;

/// The current user's control pipe: `\\.\pipe\quickdrop-<user>`, with the
/// instance suffix appended when `QUICKDROP_HOME` is set.
pub fn pipe_name() -> String {
    let user: String = std::env::var("USERNAME")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    let user = if user.is_empty() {
        "user".to_string()
    } else {
        user
    };
    match crate::paths::instance_suffix() {
        Some(suffix) => format!(r"\\.\pipe\quickdrop-{user}-{suffix}"),
        None => format!(r"\\.\pipe\quickdrop-{user}"),
    }
}

/// Accepts control connections.
pub struct PipeListener {
    name: String,
    next: NamedPipeServer,
}

impl PipeListener {
    /// Creates the pipe. Fails if it already exists, which is how a second
    /// daemon of the same user is refused.
    pub fn bind(name: &str) -> io::Result<Self> {
        let next = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(name)?;
        Ok(Self {
            name: name.to_string(),
            next,
        })
    }

    /// Waits for the next client.
    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        self.next.connect().await?;
        // Create the instance for the following client before handing this
        // one out, so the pipe name never disappears.
        let next = ServerOptions::new()
            .reject_remote_clients(true)
            .create(&self.name)?;
        Ok(std::mem::replace(&mut self.next, next))
    }
}

/// Connects to a daemon's pipe. `NotFound` means no daemon is running.
pub async fn connect(name: &str) -> io::Result<NamedPipeClient> {
    let mut attempts = 0;
    loop {
        match ClientOptions::new().open(name) {
            Ok(client) => return Ok(client),
            // Every instance is taken for a moment; the server is creating
            // the next one.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempts < 40 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn unique_name(tag: &str) -> String {
        format!(
            r"\\.\pipe\quickdrop-test-{tag}-{}-{:x}",
            std::process::id(),
            rand::random::<u64>()
        )
    }

    #[tokio::test]
    async fn clients_reach_the_listener_one_after_another() {
        let name = unique_name("echo");
        let mut listener = PipeListener::bind(&name).unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let mut pipe = listener.accept().await.unwrap();
                let mut buf = [0u8; 4];
                pipe.read_exact(&mut buf).await.unwrap();
                pipe.write_all(&buf).await.unwrap();
                pipe.flush().await.unwrap();
            }
        });
        for i in 0..3u8 {
            let mut client = connect(&name).await.unwrap();
            client.write_all(&[i; 4]).await.unwrap();
            let mut buf = [0u8; 4];
            client.read_exact(&mut buf).await.unwrap();
            assert_eq!(buf, [i; 4]);
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn second_listener_on_the_same_name_is_refused() {
        let name = unique_name("single");
        let _first = PipeListener::bind(&name).unwrap();
        assert!(PipeListener::bind(&name).is_err());
    }

    #[tokio::test]
    async fn connecting_without_a_daemon_reports_not_found() {
        let error = connect(&unique_name("none")).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn pipe_name_is_per_user_and_safe() {
        let name = pipe_name();
        assert!(name.starts_with(r"\\.\pipe\quickdrop-"));
        assert!(
            name[r"\\.\pipe\".len()..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }
}
