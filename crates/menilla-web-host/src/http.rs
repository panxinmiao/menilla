use std::{
    io::{self, Read, Write},
    net::TcpStream,
    sync::Arc,
};

const MAX_HEADERS: usize = 16 * 1024;

pub(crate) struct Request {
    pub head: bool,
    pub target: String,
    pub if_none_match: Option<String>,
}

pub(crate) enum Body {
    Empty,
    Bytes(Arc<[u8]>),
}

pub(crate) struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub length: u64,
    pub body: Body,
    pub etag: Option<String>,
    pub cache_control: &'static str,
}

impl Response {
    pub fn bytes(status: u16, content_type: &'static str, bytes: impl Into<Arc<[u8]>>) -> Self {
        let bytes = bytes.into();
        Self {
            status,
            content_type,
            length: bytes.len() as u64,
            body: Body::Bytes(bytes),
            etag: None,
            cache_control: "no-cache",
        }
    }
    pub fn error(status: u16) -> Self {
        let text = match status {
            400 => "Bad request\n",
            403 => "Forbidden\n",
            404 => "Not found\n",
            405 => "Method not allowed\n",
            409 => "Release version mismatch; reload the game\n",
            431 => "Request header too large\n",
            _ => "Internal server error\n",
        };
        let mut response = Self::bytes(status, "text/plain; charset=utf-8", text.as_bytes());
        response.cache_control = "no-store";
        response
    }
    pub fn send(mut self, stream: &mut TcpStream, head: bool) -> io::Result<()> {
        let reason = match self.status {
            200 => "OK",
            304 => "Not Modified",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            409 => "Conflict",
            431 => "Request Header Fields Too Large",
            _ => "Internal Server Error",
        };
        write!(stream,"HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: {}\r\nCross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\nCross-Origin-Resource-Policy: same-origin\r\nX-Content-Type-Options: nosniff\r\n",self.status,reason,self.content_type,self.length,self.cache_control)?;
        if let Some(etag) = &self.etag {
            write!(stream, "ETag: {etag}\r\n")?;
        }
        if self.status == 405 {
            write!(stream, "Allow: GET, HEAD\r\n")?;
        }
        write!(stream, "\r\n")?;
        if !head && self.status != 304 {
            match &mut self.body {
                Body::Empty => {}
                Body::Bytes(bytes) => stream.write_all(bytes)?,
            }
        }
        stream.flush()
    }
}

pub(crate) fn parse_headers(bytes: &[u8]) -> Result<Request, u16> {
    let text = std::str::from_utf8(bytes).map_err(|_| 400_u16)?;
    let mut lines = text.split("\r\n");
    let mut parts = lines.next().ok_or(400_u16)?.split_whitespace();
    let method = parts.next().ok_or(400_u16)?;
    let target = parts.next().ok_or(400_u16)?;
    let version = parts.next().ok_or(400_u16)?;
    if parts.next().is_some() || !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return Err(400);
    }
    let head = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return Err(405),
    };
    let mut if_none_match = None;
    let mut host = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or(400_u16)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || value.chars().any(|ch| ch.is_control() && ch != '\t')
        {
            return Err(400);
        }
        let value = value.trim();
        if name.eq_ignore_ascii_case("host") {
            host = !value.is_empty();
        }
        if name.eq_ignore_ascii_case("if-none-match") {
            if_none_match = Some(value.to_owned());
        }
        if name.eq_ignore_ascii_case("transfer-encoding")
            || (name.eq_ignore_ascii_case("content-length") && value != "0")
        {
            return Err(400);
        }
    }
    if version == "HTTP/1.1" && !host {
        return Err(400);
    }
    Ok(Request {
        head,
        target: target.to_owned(),
        if_none_match,
    })
}

pub(crate) fn read_request(stream: &mut TcpStream) -> Result<Request, u16> {
    let mut bytes = Vec::with_capacity(1024);
    let mut buffer = [0_u8; 1024];
    loop {
        let count = stream.read(&mut buffer).map_err(|_| 400_u16)?;
        if count == 0 {
            return Err(400);
        }
        bytes.extend_from_slice(&buffer[..count]);
        if bytes.len() > MAX_HEADERS {
            return Err(431);
        }
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            return parse_headers(&bytes[..end + 4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wire(response: Response, head: bool) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let sender = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            response.send(&mut socket, head).unwrap();
        });
        let mut socket = TcpStream::connect(address).unwrap();
        let mut result = String::new();
        socket.read_to_string(&mut result).unwrap();
        sender.join().unwrap();
        result
    }

    #[test]
    fn head_and_304_remain_bodyless_with_cache_and_isolation_headers() {
        for (head, status) in [(true, 200), (false, 304)] {
            let mut response = Response::bytes(status, "application/wasm", b"data".as_slice());
            response.etag = Some("\"content-hash\"".into());
            response.cache_control = "public, max-age=31536000, immutable";
            let result = wire(response, head);
            let (headers, body) = result.split_once("\r\n\r\n").unwrap();
            assert!(body.is_empty());
            assert!(headers.contains("Content-Length: 4\r\n"));
            assert!(headers.contains("Cache-Control: public, max-age=31536000, immutable"));
            assert!(headers.contains("Cross-Origin-Embedder-Policy: require-corp"));
            assert!(headers.contains("ETag: \"content-hash\""));
        }
        let result = wire(Response::error(409), false);
        assert!(result.starts_with("HTTP/1.1 409 Conflict\r\n"));
        assert!(result.contains("Cache-Control: no-store\r\n"));
        assert!(result.ends_with("Release version mismatch; reload the game\n"));
    }

    #[test]
    fn only_get_head_with_bodyless_well_formed_headers_are_accepted() {
        let get=parse_headers(b"GET /data/a%5Cb.blp HTTP/1.1\r\nHost: localhost:8090\r\nIf-None-Match: \"abc\"\r\n\r\n").unwrap();
        assert!(!get.head);
        assert_eq!(get.target, "/data/a%5Cb.blp");
        assert_eq!(get.if_none_match.as_deref(), Some("\"abc\""));
        assert!(parse_headers(b"HEAD / HTTP/1.0\r\n\r\n").unwrap().head);
        for bad in [
            b"GET / HTTP/1.1\r\n\r\n".as_slice(),
            b"GET / HTTP/1.0 extra\r\n\r\n",
            b"GET / HTTP/1.0\r\nContent-Length: 1\r\n\r\n",
            b"GET / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"GET / HTTP/1.0\r\n bad: value\r\n\r\n",
        ] {
            assert_eq!(parse_headers(bad).err(), Some(400));
        }
        assert_eq!(parse_headers(b"POST / HTTP/1.0\r\n\r\n").err(), Some(405));
    }
}
