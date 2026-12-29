use std::{
    io::{Error, ErrorKind},
    net::{IpAddr, Ipv4Addr},
};

use tokio::net::{lookup_host, TcpStream};
use tokio_tungstenite::{
    client_async_tls,
    tungstenite::{client::IntoClientRequest, handshake::client::Response, Error as WsError},
    MaybeTlsStream, WebSocketStream,
};

/// Returns a `reqwest::ClientBuilder` pinned to IPv4-only egress (`0.0.0.0`).
pub fn ipv4_http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

/// Builds an IPv4-only `reqwest::Client`, avoiding fallback to dual-stack `Client::new()`.
pub fn build_ipv4_http_client(
    configure: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
) -> reqwest::Client {
    match configure(ipv4_http_client_builder()).build() {
        Ok(client) => client,
        Err(err) => {
            tracing::error!(error = %err, "Failed to build configured IPv4 HTTP client; retrying with minimal IPv4 client");
            ipv4_http_client_builder()
                .build()
                .expect("Failed to initialize IPv4 HTTP client")
        }
    }
}

/// Connects a WebSocket strictly over IPv4 by filtering DNS results to A records
/// before opening the TCP socket and upgrading via TLS (preserving original host SNI).
pub async fn connect_ws_ipv4(
    ws_url: &str,
) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, Response), Box<WsError>> {
    let request = ws_url.into_client_request().map_err(Box::new)?;
    let uri = request.uri();
    let raw_host = uri.host().ok_or_else(|| {
        Box::new(WsError::Io(Error::new(
            ErrorKind::InvalidInput,
            format!("WebSocket URL missing host: {ws_url}"),
        )))
    })?;
    let host = raw_host.trim_start_matches('[').trim_end_matches(']');
    let port = uri.port_u16().unwrap_or_else(|| match uri.scheme_str() {
        Some("wss" | "https") => 443,
        _ => 80,
    });

    let ipv4_addrs: Vec<_> = lookup_host((host, port))
        .await
        .map_err(|e| Box::new(WsError::Io(e)))?
        .filter(|addr| addr.is_ipv4())
        .collect();

    if ipv4_addrs.is_empty() {
        return Err(Box::new(WsError::Io(Error::new(
            ErrorKind::AddrNotAvailable,
            format!("No IPv4 address resolved for {host}:{port}"),
        ))));
    }

    let mut last_err: Option<Error> = None;
    for addr in ipv4_addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return client_async_tls(request, stream).await.map_err(Box::new);
            }
            Err(err) => last_err = Some(err),
        }
    }

    Err(Box::new(WsError::Io(last_err.unwrap_or_else(|| {
        Error::new(
            ErrorKind::AddrNotAvailable,
            format!("Failed to connect via IPv4 to {host}:{port}"),
        )
    }))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::timeout,
    };
    use tokio_tungstenite::tungstenite::protocol::Message;

    #[tokio::test]
    async fn http_client_uses_ipv4_and_rejects_ipv6() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, peer) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            let _ = socket.write_all(resp.as_bytes()).await;
            peer
        });

        let client = build_ipv4_http_client(|b| b.timeout(Duration::from_secs(2)));
        let body = client
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body, "ok");

        let peer = server.await.unwrap();
        assert!(peer.is_ipv4(), "expected IPv4 peer, got {peer}");

        if let Ok(v6_listener) = TcpListener::bind("[::1]:0").await {
            let v6_addr = v6_listener.local_addr().unwrap();
            let v6_res = timeout(
                Duration::from_secs(2),
                client.get(format!("http://{v6_addr}/")).send(),
            )
            .await;
            assert!(
                !matches!(v6_res, Ok(Ok(_))),
                "IPv4-only HTTP client must not connect to IPv6 endpoint {v6_addr}"
            );
            drop(v6_listener);
        }
    }

    #[tokio::test]
    async fn ws_client_uses_ipv4_and_rejects_ipv6() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, peer) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            if let Some(Ok(Message::Text(txt))) = ws.next().await {
                ws.send(Message::Text(format!("echo:{txt}"))).await.unwrap();
            }
            let _ = ws.close(None).await;
            peer
        });

        let (mut client_ws, _) = connect_ws_ipv4(&format!("ws://{addr}/ws")).await.unwrap();
        client_ws.send(Message::Text("ping".into())).await.unwrap();
        let msg = client_ws.next().await.unwrap().unwrap();
        assert_eq!(msg.into_text().unwrap(), "echo:ping");
        let _ = client_ws.close(None).await;

        let peer = server.await.unwrap();
        assert!(peer.is_ipv4(), "expected IPv4 peer, got {peer}");

        let v6_err = connect_ws_ipv4("ws://[::1]:9/")
            .await
            .expect_err("IPv4-only WS client must reject IPv6");
        assert!(
            matches!(*v6_err, WsError::Io(ref e) if e.kind() == ErrorKind::AddrNotAvailable),
            "unexpected error for IPv6 WS target: {v6_err}"
        );
    }
}
