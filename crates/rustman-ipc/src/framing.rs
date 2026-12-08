//! Length-prefixed JSON over any async byte stream.

use std::io;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// A frame larger than this is refused before it is buffered.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Why a frame couldn't be read or written.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("connection closed")]
    Closed,
    #[error("frame is {0} bytes, larger than the {MAX_FRAME} byte limit")]
    TooLarge(usize),
    #[error("invalid frame: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] io::Error),
}

impl FrameError {
    /// Whether the peer went away rather than sent something wrong.
    pub fn is_closed(&self) -> bool {
        matches!(self, Self::Closed | Self::Io(_))
    }
}

pub(crate) async fn write_frame<W, T>(writer: &mut W, frame: &T) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let body = serde_json::to_vec(frame)?;
    let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLarge(body.len()))?;
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge(body.len()));
    }
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

pub(crate) async fn read_frame<R, T>(reader: &mut R) -> Result<T, FrameError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len = [0_u8; 4];
    reader.read_exact(&mut len).await.map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            FrameError::Closed
        } else {
            FrameError::Io(e)
        }
    })?;
    let len = usize::try_from(u32::from_be_bytes(len)).unwrap_or(usize::MAX);
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    if len == 0 {
        return Err(FrameError::Json(serde_json::Error::io(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty frame",
        ))));
    }
    let mut body = vec![0_u8; len];
    reader.read_exact(&mut body).await.map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            FrameError::Closed
        } else {
            FrameError::Io(e)
        }
    })?;
    Ok(serde_json::from_slice(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Frame, Hello};

    #[tokio::test]
    async fn a_frame_round_trips_and_a_huge_length_is_refused() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let frame = Frame::Hello(Hello {
            protocol: 1,
            token: "t".into(),
            client: "test".into(),
        });
        write_frame(&mut a, &frame).await.unwrap();
        let back: Frame = read_frame(&mut b).await.unwrap();
        assert!(matches!(back, Frame::Hello(hello) if hello.token == "t"));

        tokio::io::AsyncWriteExt::write_all(
            &mut a,
            &(u32::try_from(MAX_FRAME + 1).unwrap()).to_be_bytes(),
        )
        .await
        .unwrap();
        let err = read_frame::<_, Frame>(&mut b).await.unwrap_err();
        assert!(matches!(err, FrameError::TooLarge(_)), "{err}");
    }

    #[tokio::test]
    async fn a_closed_peer_is_not_an_invalid_message() {
        let (a, mut b) = tokio::io::duplex(16);
        drop(a);
        let err = read_frame::<_, Frame>(&mut b).await.unwrap_err();
        assert!(err.is_closed(), "{err}");
    }
}
