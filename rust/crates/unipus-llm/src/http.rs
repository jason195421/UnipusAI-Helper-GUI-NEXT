//! 最小化的 HTTP 抽象：提供 GET / POST 与超时控制，且不跟随重定向。
//!
//! Python 侧 `answer_api` 用 `requests`（`allow_redirects=False`），`update_check` 用 `urllib`；
//! 两者语义一致，这里合并成一个 trait，生产环境用 reqwest 实现，测试注入假实现。

use std::time::Duration;

use async_trait::async_trait;

/// 发送 GET / POST 请求的会话。返回 `(状态码, 响应体)`；网络层失败以 `Err` 返回。
#[async_trait]
pub trait HttpSession: Send + Sync {
    async fn get(
        &self,
        url: &str,
        headers: &[(&str, String)],
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), String>;

    /// 发送 POST 请求。少数只读会话可保留默认实现，调用方会收到明确错误。
    async fn post(
        &self,
        _url: &str,
        _headers: &[(&str, String)],
        _body: &[u8],
        _timeout: Duration,
    ) -> Result<(u16, Vec<u8>), String> {
        Err("HTTP POST is not supported by this session".to_owned())
    }
}

/// 基于 reqwest 的实现：不跟随 3xx，任何状态码都原样返回。
pub struct ReqwestSession {
    client: reqwest::Client,
}

impl Default for ReqwestSession {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestSession {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|e| panic!("failed to build reqwest client: {e}"));
        Self { client }
    }
}

#[async_trait]
impl HttpSession for ReqwestSession {
    async fn get(
        &self,
        url: &str,
        headers: &[(&str, String)],
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), String> {
        let mut request = self.client.get(url).timeout(timeout);
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|e| e.to_string())?;
        Ok((status, body.to_vec()))
    }

    async fn post(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), String> {
        let mut request = self.client.post(url).timeout(timeout).body(body.to_vec());
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|e| e.to_string())?;
        Ok((status, body.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use super::*;

    fn read_request(stream: &mut TcpStream) -> Vec<u8> {
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        let mut expected_len = None;
        loop {
            let count = stream.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..count]);
            if expected_len.is_none() {
                if let Some(header_end) =
                    request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let headers = String::from_utf8_lossy(&request[..header_end]);
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    expected_len = Some(header_end + 4 + content_length);
                }
            }
            if expected_len.is_some_and(|length| request.len() >= length) {
                break;
            }
        }
        request
    }

    #[tokio::test]
    async fn reqwest_session_post_sends_json_and_returns_status_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            stream
                .write_all(
                    b"HTTP/1.1 201 Created\r\nContent-Length: 5\r\nConnection: close\r\n\r\nready",
                )
                .unwrap();
            request
        });

        let (status, body) = ReqwestSession::new()
            .post(
                &format!("http://{address}/probe"),
                &[
                    ("Content-Type", "application/json".to_owned()),
                    ("Authorization", "Bearer test-key".to_owned()),
                ],
                br#"{"ping":true}"#,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(status, 201);
        assert_eq!(body, b"ready");

        let request = String::from_utf8(server.join().unwrap()).unwrap();
        assert!(request.starts_with("POST /probe HTTP/1.1\r\n"));
        assert!(request
            .to_ascii_lowercase()
            .contains("content-type: application/json"));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer test-key"));
        assert!(request.ends_with("{\"ping\":true}"));
    }
}
