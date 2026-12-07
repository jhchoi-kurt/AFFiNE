//! Plain-text HTTP and WebSocket transports on the host runtime.
//!
//! These transports reach `http://` and `ws://` servers only (a self-hosted or local server).
//! They refuse `https://` and `wss://` before they connect: on macOS, `NSURLSession` carries
//! those (`transport::ByScheme`).

use affine_client::remote::{ByteStream, ChunkSource, RemoteFuture};
use futures::{
    SinkExt as _, StreamExt as _,
    channel::{
        mpsc::{self, UnboundedSender},
        oneshot,
    },
};
use reqwest::{Method, redirect::Policy};
use tokio::{runtime::Handle, task::JoinHandle};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest as _, http::HeaderName};

use super::transport::{
    ByteHttp, ByteHttpError, ByteHttpFuture, ByteRequest, ByteSocket, ByteStreamFuture,
    SocketCommand, SocketEvent, remote_error,
};
use affine_compat_v027::http::RawHttpResponse;

/// The body chunks that the transfer task may read ahead of the consumer.
const STREAM_AHEAD: usize = 8;

const NO_TLS: &str = "This build of AFFiNE cannot reach servers over HTTPS yet.";

pub struct PlainHttp {
    client: reqwest::Client,
    runtime: Handle,
}

impl PlainHttp {
    pub fn new(runtime: Handle) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()?;
        Ok(Self { client, runtime })
    }
}

type Head = (u16, Vec<(String, String)>);

async fn respond(
    client: reqwest::Client,
    request: ByteRequest,
) -> Result<(Head, reqwest::Response), ByteHttpError> {
    if !request.url.starts_with("http://") {
        return Err(ByteHttpError::Unsupported(NO_TLS.into()));
    }
    let method =
        Method::from_bytes(request.method.as_bytes()).map_err(|_| ByteHttpError::Network)?;
    let mut builder = client.request(method, &request.url);
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    if let Some(body) = request.body {
        builder = builder.body(body);
    }
    let response = builder.send().await.map_err(|_| ByteHttpError::Network)?;
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
        })
        .collect();
    Ok(((response.status().as_u16(), headers), response))
}

/// The body of a streamed response. Dropping it aborts the transfer task, which closes the
/// connection.
struct PlainChunks {
    chunks: mpsc::Receiver<Result<Vec<u8>, ByteHttpError>>,
    task: JoinHandle<()>,
}

impl Drop for PlainChunks {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ChunkSource for PlainChunks {
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move { self.chunks.next().await.transpose().map_err(remote_error) })
    }
}

impl ByteHttp for PlainHttp {
    fn open_stream(&self, request: ByteRequest) -> ByteStreamFuture {
        let client = self.client.clone();
        let (head_sender, head) = oneshot::channel();
        let (mut sender, chunks) = mpsc::channel(STREAM_AHEAD);
        let task = self.runtime.spawn(async move {
            let mut response = match respond(client, request).await {
                Ok((sent, response)) => {
                    let _ = head_sender.send(Ok(sent));
                    response
                }
                Err(error) => {
                    let _ = head_sender.send(Err(error));
                    return;
                }
            };
            loop {
                let chunk = match response.chunk().await {
                    Ok(Some(chunk)) => Ok(chunk.to_vec()),
                    Ok(None) => return,
                    Err(_) => Err(ByteHttpError::Network),
                };
                let failed = chunk.is_err();
                // The send waits while the consumer is `STREAM_AHEAD` chunks behind, and
                // fails once the consumer dropped the stream.
                if sender.send(chunk).await.is_err() || failed {
                    return;
                }
            }
        });
        let body = PlainChunks { chunks, task };
        Box::pin(async move {
            let (status, headers) = head.await.map_err(|_| ByteHttpError::Network)??;
            Ok(ByteStream::new(status, headers, Box::new(body)))
        })
    }

    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        let client = self.client.clone();
        let task = self.runtime.spawn(async move {
            let ((status, headers), response) = respond(client, request).await?;
            let body = response.bytes().await.map_err(|_| ByteHttpError::Network)?;
            Ok(RawHttpResponse {
                status,
                headers,
                body: body.to_vec(),
            })
        });
        Box::pin(async move { task.await.map_err(|_| ByteHttpError::Network)? })
    }
}

pub struct PlainSocket {
    runtime: Handle,
}

impl PlainSocket {
    pub fn new(runtime: Handle) -> Self {
        Self { runtime }
    }
}

impl ByteSocket for PlainSocket {
    fn open(
        &self,
        url: String,
        headers: Vec<(String, String)>,
        events: UnboundedSender<SocketEvent>,
    ) -> UnboundedSender<SocketCommand> {
        let (commands, mut received) = mpsc::unbounded::<SocketCommand>();
        self.runtime.spawn(async move {
            let closed = |reason: &str| {
                let _ = events.unbounded_send(SocketEvent::Closed(reason.to_owned()));
            };
            if !url.starts_with("ws://") {
                return closed(NO_TLS);
            }
            let Ok(mut request) = url.as_str().into_client_request() else {
                return closed("invalid socket URL");
            };
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), value.parse()) {
                    request.headers_mut().insert(name, value);
                }
            }
            let Ok((stream, _)) = tokio_tungstenite::connect_async(request).await else {
                return closed("connection failed");
            };
            let (mut sink, mut stream) = stream.split();
            let _ = events.unbounded_send(SocketEvent::Opened);
            loop {
                tokio::select! {
                    command = received.next() => {
                        let message = match command {
                            Some(SocketCommand::Text(text)) => Message::text(text),
                            Some(SocketCommand::Binary(bytes)) => Message::binary(bytes),
                            Some(SocketCommand::Close) | None => {
                                let _ = sink.close().await;
                                return closed("closed by client");
                            }
                        };
                        if sink.send(message).await.is_err() {
                            return closed("send failed");
                        }
                    }
                    message = stream.next() => {
                        let event = match message {
                            Some(Ok(Message::Text(text))) => SocketEvent::Text(text.as_str().to_owned()),
                            Some(Ok(Message::Binary(bytes))) => SocketEvent::Binary(bytes.to_vec()),
                            Some(Ok(Message::Close(_))) | None => return closed("closed by server"),
                            Some(Ok(_)) => continue,
                            Some(Err(_)) => return closed("connection lost"),
                        };
                        let _ = events.unbounded_send(event);
                    }
                }
            }
        });
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_streams_chunks_cancels_on_drop_and_keeps_error_and_redirect_statuses() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let http = PlainHttp::new(runtime.handle().clone()).expect("client");
        crate::cloud::stream_tests::check_streaming(&http);
    }
}
