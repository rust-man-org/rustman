//! One local connection per explicit pairing. No workspace or database access.
mod relay;

pub use relay::relay;

use std::io;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
pub use interprocess::local_socket::tokio::Stream;
use interprocess::local_socket::{ListenerOptions, Name, tokio::prelude::*};
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Pair {
    id: Uuid,
    secret: Uuid,
}

impl std::fmt::Debug for Pair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MCP pairing [redacted]")
    }
}

impl Pair {
    pub fn fresh() -> Self {
        Self {
            id: Uuid::new_v4(),
            secret: Uuid::new_v4(),
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn code(&self) -> String {
        format!("{}.{}", self.id.simple(), self.secret.simple())
    }

    pub fn parse(s: &str) -> Option<Self> {
        let (id, secret) = s.split_once('.')?;
        Some(Self {
            id: id.parse().ok()?,
            secret: secret.parse().ok()?,
        })
    }

    #[cfg(unix)]
    fn directory(&self) -> std::path::PathBuf {
        std::path::Path::new("/tmp").join(format!("rustman-{}", self.id.simple()))
    }

    #[cfg(unix)]
    fn name(&self) -> io::Result<Name<'static>> {
        use interprocess::local_socket::GenericFilePath;
        self.directory()
            .join("pair.sock")
            .to_fs_name::<GenericFilePath>()
    }

    #[cfg(windows)]
    fn name(&self) -> io::Result<Name<'static>> {
        use interprocess::local_socket::GenericNamespaced;
        format!("rustman-{}", self.id.simple()).to_ns_name::<GenericNamespaced>()
    }

    fn proof(&self, role: &[u8], challenge: &[u8]) -> io::Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes())
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        mac.update(b"rustman-mcp-v1");
        mac.update(self.id.as_bytes());
        mac.update(role);
        mac.update(challenge);
        Ok(mac)
    }

    pub fn listen(&self) -> io::Result<Pending> {
        #[cfg(unix)]
        let directory = {
            use std::os::unix::fs::DirBuilderExt;
            let dir = self.directory();
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
            Directory(dir)
        };
        let listener = ListenerOptions::new().name(self.name()?).create_tokio()?;
        Ok(Pending {
            listener,
            pair: self.clone(),
            #[cfg(unix)]
            _directory: directory,
        })
    }

    pub async fn connect(&self) -> io::Result<Stream> {
        timeout(Duration::from_secs(5), async {
            let mut stream = Stream::connect(self.name()?).await?;
            let mut challenge = [0; 16];
            stream.read_exact(&mut challenge).await?;
            let mut tag = [0; 32];
            stream.read_exact(&mut tag).await?;
            self.proof(b"desktop", &challenge)?
                .verify_slice(&tag)
                .map_err(|_| io::ErrorKind::PermissionDenied)?;
            stream
                .write_all(&self.proof(b"helper", &challenge)?.finalize().into_bytes())
                .await?;
            Ok(stream)
        })
        .await?
    }
}

#[cfg(unix)]
struct Directory(std::path::PathBuf);
#[cfg(unix)]
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

pub struct Pending {
    listener: interprocess::local_socket::tokio::Listener,
    pair: Pair,
    #[cfg(unix)]
    _directory: Directory,
}

impl Pending {
    /// Consume the listener even if the first connection fails authentication.
    pub async fn accept(self) -> io::Result<Stream> {
        let mut stream = self.listener.accept().await?;
        timeout(Duration::from_secs(5), async {
            let nonce = Uuid::new_v4();
            let challenge = nonce.as_bytes();
            stream.write_all(challenge).await?;
            stream
                .write_all(
                    &self
                        .pair
                        .proof(b"desktop", challenge)?
                        .finalize()
                        .into_bytes(),
                )
                .await?;
            let mut tag = [0; 32];
            stream.read_exact(&mut tag).await?;
            self.pair
                .proof(b"helper", challenge)?
                .verify_slice(&tag)
                .map_err(|_| io::ErrorKind::PermissionDenied)?;
            Ok(stream)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pairing_is_single_use() {
        let pair = Pair::fresh();
        let pending = pair.listen().unwrap();
        let other = Pair::parse(&pair.code()).unwrap();
        let (a, b) = tokio::join!(pending.accept(), other.connect());
        assert!(a.is_ok() && b.is_ok());
        assert!(pair.connect().await.is_err());
        assert!(!format!("{pair:?}").contains(&pair.code()));
    }

    #[tokio::test]
    async fn unrelated_secret_cannot_open_a_session() {
        let pair = Pair::fresh();
        let pending = pair.listen().unwrap();
        let wrong = Pair {
            id: pair.id,
            ..Pair::fresh()
        };
        let (a, b) = tokio::join!(pending.accept(), wrong.connect());
        assert!(a.is_err() && b.is_err());
    }
}
