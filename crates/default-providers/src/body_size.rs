//! A ceiling on how many bytes one request body may carry (D262).
//!
//! The body deadline ([`crate::body_deadline`]) bounds a body that arrives too
//! *slowly*. Nothing bounded one that arrives too *much*: a handler that reads
//! `await request.arrayBuffer()` held a 1.5 GB upload in memory, at about three
//! times its size, from one unauthenticated request. Bun caps a request body at
//! 128 MiB by default (`maxRequestBodySize`); this is that rule, under that name.
//!
//! A body that *declares* more than the ceiling (`Content-Length`) is refused
//! with `413` before the program sees it — the connection does that, not this.
//! This wrapper is the other half: a body whose size was not declared (chunked,
//! or HTTP/2 without `content-length`) is counted as it arrives, and the read
//! that crosses the ceiling fails with `ERR_BODY_TOO_LARGE`. The stream ends
//! there; a connection whose body was abandoned is closed after the answer.

use std::pin::Pin;
use std::task::{Context, Poll};

use es_runtime_common::ErrorCode;
use es_runtime_providers::{ByteStream, ProviderError};
use futures_core::Stream;

/// Wraps a body stream with a byte ceiling.
pub(crate) struct BodySize {
    inner: ByteStream,
    max: u64,
    received: u64,
    /// Set once the ceiling was crossed, so the stream ends after its error.
    over: bool,
}

impl BodySize {
    /// `body` held to `max` bytes, or `body` unchanged when there is no limit.
    pub(crate) fn wrap(body: ByteStream, max: Option<u64>) -> ByteStream {
        match max {
            None => body,
            Some(max) => Box::pin(BodySize {
                inner: body,
                max,
                received: 0,
                over: false,
            }),
        }
    }
}

/// The error a body past `max` bytes fails with — the same words whether it
/// was declared too large or counted past the line.
pub(crate) fn too_large(max: u64) -> ProviderError {
    ProviderError::Coded {
        code: ErrorCode::BodyTooLarge,
        message: format!(
            "the request body is larger than this server's {max}-byte limit \
             (serve's maxRequestBodySize)"
        ),
    }
}

impl Stream for BodySize {
    type Item = Result<Vec<u8>, ProviderError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.over {
            return Poll::Ready(None);
        }
        match Pin::new(&mut this.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.received = this.received.saturating_add(chunk.len() as u64);
                if this.received > this.max {
                    this.over = true;
                    return Poll::Ready(Some(Err(too_large(this.max))));
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    fn body(chunks: &[usize]) -> ByteStream {
        let chunks: Vec<Result<Vec<u8>, ProviderError>> =
            chunks.iter().map(|&n| Ok(vec![0u8; n])).collect();
        Box::pin(futures_util::stream::iter(chunks))
    }

    async fn drain(mut body: ByteStream) -> (u64, Option<ProviderError>) {
        let mut got = 0;
        while let Some(item) = body.next().await {
            match item {
                Ok(chunk) => got += chunk.len() as u64,
                Err(e) => return (got, Some(e)),
            }
        }
        (got, None)
    }

    #[tokio::test]
    async fn a_body_at_the_ceiling_passes_whole() {
        let (got, failed) = drain(BodySize::wrap(body(&[40, 60]), Some(100))).await;
        assert_eq!(got, 100);
        assert!(failed.is_none());
    }

    #[tokio::test]
    async fn the_read_that_crosses_the_ceiling_fails_and_the_stream_ends() {
        let mut wrapped = BodySize::wrap(body(&[60, 60, 60]), Some(100));
        assert_eq!(wrapped.next().await.unwrap().unwrap().len(), 60);
        let err = wrapped.next().await.unwrap().unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::BodyTooLarge), "{err}");
        assert!(err.to_string().contains("100-byte limit"), "{err}");
        assert!(wrapped.next().await.is_none(), "nothing after the error");
    }

    #[tokio::test]
    async fn no_ceiling_is_the_body_unchanged() {
        let (got, failed) = drain(BodySize::wrap(body(&[1 << 20; 4]), None)).await;
        assert_eq!(got, 4 << 20);
        assert!(failed.is_none());
    }
}
