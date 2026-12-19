use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use mijia_service::{
    Error, Result,
    ports::{Connector, Hub, LoginCode, Operation},
};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use url::Url;

use crate::{
    protocol::{self, Channel, FirstRound, SecondRound},
    rpc::{Client, Peer},
};

const DEADLINE: Duration = Duration::from_secs(10);
const BAD_URL: Error = Error::Invalid("GATEWAY_URL");

pub fn endpoint(input: &str) -> Result<Url> {
    let value = input.trim();
    let bare = value.trim_end_matches('/');
    let address = if bare.parse::<Ipv4Addr>().is_ok() || bare.parse::<SocketAddrV4>().is_ok() {
        format!("http://{bare}")
    } else {
        let scheme = value.split_once("://").ok_or(BAD_URL)?.1;
        if scheme.starts_with(['/', '?', '#']) {
            return Err(BAD_URL);
        }
        value.to_owned()
    };
    let mut url = Url::parse(&address).map_err(|_| BAD_URL)?;
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
    {
        return Err(BAD_URL);
    }
    let scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        _ => return Err(BAD_URL),
    };
    url.set_scheme(scheme).map_err(|_| BAD_URL)?;
    url.set_path(&format!(
        "{}/centrallinkws/",
        url.path().trim_end_matches('/')
    ));
    url.set_fragment(None);
    Ok(url)
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    message: Vec<u8>,
) -> Result<()> {
    timeout(DEADLINE, socket.send(Message::Binary(message.into())))
        .await
        .map_err(|_| Error::Timeout("gateway send"))?
        .map_err(|_| Error::Disconnected)
}

async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
) -> Result<Vec<u8>> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => return Ok(bytes.to_vec()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(Message::Text(_) | Message::Frame(_))) => {
                return Err(Error::Protocol("expected binary WebSocket"));
            }
            _ => return Err(Error::Disconnected),
        }
    }
}

async fn handshake_frame<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
) -> Result<Vec<u8>> {
    timeout(DEADLINE, receive(socket))
        .await
        .map_err(|_| Error::Timeout("gateway authentication"))?
}

struct EncryptedPeer<S> {
    socket: WebSocketStream<S>,
    channel: Channel,
}
impl<S: AsyncRead + AsyncWrite + Send + Unpin + 'static> Peer for EncryptedPeer<S> {
    type Frame = Vec<u8>;
    fn encode(&mut self, request: Value) -> Result<Self::Frame> {
        let bytes = serde_json::to_vec(&request).map_err(|_| Error::Invalid("RPC JSON"))?;
        self.channel.encode(&bytes).map_err(|error| match error {
            Error::Protocol("oversized frame") => Error::Invalid("oversized RPC"),
            other => other,
        })
    }
    async fn send(&mut self, frame: Self::Frame) -> Result<()> {
        send(&mut self.socket, frame).await
    }
    async fn receive(&mut self) -> Result<Value> {
        let message = receive(&mut self.socket).await?;
        let data = self.channel.decode(&message)?;
        serde_json::from_slice(&data).map_err(|_| Error::Protocol("invalid RPC JSON"))
    }
}

// 连接建立后的帧顺序、等待时限与错误处理由真实套接字和内存夹具共用。
async fn authenticate<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: WebSocketStream<S>,
    begin: impl FnOnce() -> Result<(FirstRound, Vec<u8>)>,
    advance: impl FnOnce(FirstRound, &[u8]) -> Result<(SecondRound, Vec<u8>)>,
) -> Result<EncryptedPeer<S>> {
    send(&mut socket, protocol::OFFER.to_vec()).await?;
    protocol::accept_protocol(&handshake_frame(&mut socket).await?)?;
    let (first, bytes) = begin()?;
    send(&mut socket, bytes).await?;
    let (second, bytes) = advance(first, &handshake_frame(&mut socket).await?)?;
    send(&mut socket, bytes).await?;
    let mut exchange = second.accept(&handshake_frame(&mut socket).await?)?;
    // Only silence selects the local-first variant. Invalid frames
    // and explicit rejections terminate the login immediately.
    match timeout(Duration::from_secs(3), receive(&mut socket)).await {
        Ok(message) => {
            exchange.receive(&message?)?;
            send(&mut socket, exchange.send()?).await?;
        }
        Err(_) => {
            send(&mut socket, exchange.send()?).await?;
            exchange.receive(&handshake_frame(&mut socket).await?)?;
        }
    }
    Ok(EncryptedPeer {
        socket,
        channel: exchange.finish()?,
    })
}

pub struct WebSocketConnector;

impl Connector for WebSocketConnector {
    fn connect(&self, address: String, code: LoginCode) -> Operation<'_, Arc<dyn Hub>> {
        Box::pin(async move {
            let url = endpoint(&address)?;
            let config = WebSocketConfig::default()
                .max_frame_size(Some(protocol::MAX_FRAME))
                .max_message_size(Some(protocol::MAX_FRAME));
            let (socket, _) = timeout(
                DEADLINE,
                connect_async_with_config(url.as_str(), Some(config), true),
            )
            .await
            .map_err(|_| Error::Timeout("gateway handshake"))?
            .map_err(|_| Error::Disconnected)?;
            let peer = authenticate(socket, || FirstRound::begin(code), FirstRound::accept).await?;
            Ok(Client::spawn(peer) as Arc<dyn Hub>)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::wire_frame;
    use tokio::{io::DuplexStream, time::Instant};
    use tokio_tungstenite::tungstenite::protocol::Role;

    type Socket = WebSocketStream<DuplexStream>;

    async fn pair() -> (Socket, Socket) {
        let (client, server) = tokio::io::duplex(4096);
        tokio::join!(
            WebSocketStream::from_raw_socket(client, Role::Client, None),
            WebSocketStream::from_raw_socket(server, Role::Server, None)
        )
    }

    async fn through_rounds(server: &mut Socket) {
        for (expected, reply) in [
            ("offer", "selected"),
            ("clientFirst", "serverFirst"),
            ("clientSecond", "serverSecond"),
        ] {
            assert_eq!(handshake_frame(server).await.unwrap(), wire_frame(expected));
            send(server, wire_frame(reply)).await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn reference_frames_negotiate_both_orders_and_deliver_the_first_rpc() {
        for local_first in [false, true] {
            let (client, mut server) = pair().await;
            let peer = async {
                through_rounds(&mut server).await;
                let start = Instant::now();
                if !local_first {
                    send(&mut server, wire_frame("serverExchange"))
                        .await
                        .unwrap();
                }
                let response = handshake_frame(&mut server).await.unwrap();
                assert_eq!(response[0], protocol::SESSION_KEY);
                assert_eq!(response.len(), 45);
                assert_eq!(start.elapsed() >= Duration::from_secs(3), local_first);
                if local_first {
                    send(&mut server, wire_frame("serverExchange"))
                        .await
                        .unwrap();
                }
                send(&mut server, wire_frame("serverData")).await.unwrap();
            };
            let (result, ()) = tokio::join!(
                authenticate(
                    client,
                    FirstRound::fixture_begin,
                    FirstRound::fixture_accept
                ),
                peer
            );
            let mut connected = result.unwrap();
            assert_eq!(
                connected.receive().await.unwrap(),
                serde_json::json!({"id":7,"result":[]})
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn rejection_and_unexpected_frames_end_authentication_without_switching_order() {
        for rejected in [true, false] {
            let (client, mut server) = pair().await;
            let peer = async {
                through_rounds(&mut server).await;
                let reply = if rejected { "rejected" } else { "serverData" };
                send(&mut server, wire_frame(reply)).await.unwrap();
                assert!(matches!(
                    handshake_frame(&mut server).await,
                    Err(Error::Disconnected)
                ));
            };
            let start = Instant::now();
            let (result, ()) = tokio::join!(
                authenticate(
                    client,
                    FirstRound::fixture_begin,
                    FirstRound::fixture_accept
                ),
                peer
            );
            assert!(start.elapsed() < Duration::from_secs(3));
            if rejected {
                assert!(matches!(result, Err(Error::LoginRejected)));
            } else {
                assert!(matches!(result, Err(Error::Protocol(_))));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn silence_after_local_exchange_is_a_timeout_not_a_rejected_login() {
        let (client, mut server) = pair().await;
        let peer = async {
            through_rounds(&mut server).await;
            let start = Instant::now();
            let local = handshake_frame(&mut server).await.unwrap();
            assert_eq!(local[0], protocol::SESSION_KEY);
            assert!(start.elapsed() >= Duration::from_secs(3));
            Instant::now()
        };
        let (result, sent) = tokio::join!(
            authenticate(
                client,
                FirstRound::fixture_begin,
                FirstRound::fixture_accept
            ),
            peer
        );
        assert!(sent.elapsed() >= DEADLINE);
        assert!(matches!(
            result,
            Err(Error::Timeout("gateway authentication"))
        ));
        assert!(matches!(
            handshake_frame(&mut server).await,
            Err(Error::Disconnected)
        ));
    }

    #[test]
    fn websocket_endpoint() {
        assert_eq!(
            endpoint("127.0.0.1:1234").unwrap().as_str(),
            "ws://127.0.0.1:1234/centrallinkws/"
        );
        assert_eq!(
            endpoint("https://hub.invalid/path/?x=y#section")
                .unwrap()
                .as_str(),
            "wss://hub.invalid/path/centrallinkws/?x=y"
        );
        for bad in [
            "",
            "http:///missing",
            "ftp://hub.invalid",
            "bad.local:123",
            "127.0.0.1:0",
        ] {
            assert!(endpoint(bad).is_err());
        }
    }
}
