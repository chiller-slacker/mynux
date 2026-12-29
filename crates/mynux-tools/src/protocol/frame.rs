//! `Content-Length` 帧读写（LSP 与 DAP 同款分帧）。
//!
//! 帧格式：
//! ```text
//! Content-Length: <n>\r\n
//! \r\n
//! <n 字节 JSON 体>
//! ```
//! 本波不引入 LSP / DAP 客户端库，直接按协议分帧手写；JSON 体用 `serde_json`。
//!
//! 容量上限（契约 §2，见 `docs/next/调试器与LSP契约.md`）：
//!
//! - 单帧头部（含换行）最多 [`MAX_HEADER_BYTES`]（8 KiB）；
//! - 帧体最多 [`MAX_BODY_BYTES`]（16 MiB）。
//!
//! 分配前先校验声明长度，超限返回 `io::ErrorKind::InvalidData`，绝不按声明
//! 长度做巨额预分配（ISS-W4-02）。

use std::io::{self, BufRead, Write};

/// 单帧头部最大字节数（含 `\r\n`）。
pub const MAX_HEADER_BYTES: usize = 8 * 1024;
/// 单帧体最大字节数（16 MiB）。
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// 写入一帧。`body` 为已序列化的 JSON 字节。
pub fn write_frame<W: Write>(w: &mut W, body: &[u8]) -> io::Result<()> {
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(body)?;
    w.flush()
}

/// 从 `r` 读取头部的一行（读到 `\n` 或 EOF）。超过 `limit` 字节即返回
/// `InvalidData`，不会把巨型头部整行读入内存。
fn read_header_line<R: BufRead>(r: &mut R, limit: usize) -> io::Result<Vec<u8>> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        let buf = r.fill_buf()?.to_vec();
        if buf.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "stream closed before frame headers",
            ));
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(idx) => {
                line.extend_from_slice(&buf[..=idx]);
                r.consume(idx + 1);
                break;
            }
            None => {
                if line.len() + buf.len() > limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("头部行超过 {limit} 字节上限"),
                    ));
                }
                line.extend_from_slice(&buf);
                r.consume(buf.len());
            }
        }
    }
    if line.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("头部行超过 {limit} 字节上限"),
        ));
    }
    Ok(line)
}

/// 读取一帧，返回 JSON 体字节。EOF 时返回 `io::ErrorKind::UnexpectedEof`；
/// 头部或帧体超上限、头部畸形时返回 `io::ErrorKind::InvalidData`。
pub fn read_frame<R: BufRead>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut content_length: Option<usize> = None;
    let mut header_total: usize = 0;

    loop {
        let raw = read_header_line(r, MAX_HEADER_BYTES)?;
        header_total += raw.len();
        if header_total > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("头部合计超过 {MAX_HEADER_BYTES} 字节上限"),
            ));
        }

        // 去掉结尾的 `\r\n` / `\n`。
        let trimmed: &[u8] = raw
            .strip_suffix(b"\r\n")
            .or_else(|| raw.strip_suffix(b"\n"))
            .unwrap_or(&raw);

        if trimmed.is_empty() {
            break;
        }

        let Some(colon) = trimmed.iter().position(|&b| b == b':') else {
            // 无冒号的畸形头部行：按协议忽略（与 Content-Type 等扩展头一致）。
            continue;
        };
        let (key, value) = trimmed.split_at(colon);
        let value = std::str::from_utf8(&value[1..]).unwrap_or("").trim();
        let key = std::str::from_utf8(key).unwrap_or("");

        if key.eq_ignore_ascii_case("Content-Length") {
            let len = value.parse::<usize>().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("非法 Content-Length: '{value}'"),
                )
            })?;
            content_length = Some(len);
        }
        // 其他头部（Content-Type 等）按协议忽略。
    }

    let len = content_length.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "缺少 Content-Length 头")
    })?;

    if len > MAX_BODY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "帧体声明长度 {len} 超过 {MAX_BODY_BYTES} 字节上限（{:.1} MiB）",
                MAX_BODY_BYTES as f64 / (1024.0 * 1024.0)
            ),
        ));
    }

    // 上限已校验（≤ 16 MiB），再做有界分配。
    let mut body = vec![0u8; len];
    io::Read::read_exact(r, &mut body)?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write!(
            &mut out,
            "Content-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn normal_frame_roundtrip() {
        let body = br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#;
        let mut cursor = Cursor::new(frame(body));
        let got = read_frame(&mut cursor).unwrap();
        assert_eq!(got, body);
    }

    #[test]
    fn two_coalesced_frames_do_not_lose_bytes() {
        let mut stream = Vec::new();
        let b1 = br#"{"id":1}"#;
        let b2 = br#"{"id":2}"#;
        stream.extend_from_slice(&frame(b1));
        stream.extend_from_slice(&frame(b2));
        let mut cursor = Cursor::new(stream);
        let f1 = read_frame(&mut cursor).unwrap();
        let f2 = read_frame(&mut cursor).unwrap();
        assert_eq!(f1, b1);
        assert_eq!(f2, b2);
    }

    #[test]
    fn split_byte_by_byte_feed() {
        let body = br#"{"method":"initialized"}"#;
        let bytes = frame(body);
        // 逐字节喂给 BufRead：用带缓冲的读取器包一层 Cursor。
        let mut cursor = Cursor::new(bytes);
        let mut reader = std::io::BufReader::with_capacity(1, &mut cursor);
        let got = read_frame(&mut reader).unwrap();
        assert_eq!(got, body);
    }

    #[test]
    fn oversized_body_length_rejected_before_alloc() {
        let header = b"Content-Length: 999999999\r\n\r\n";
        let mut cursor = Cursor::new(&header[..]);
        let err = read_frame(&mut cursor).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn oversized_body_length_64m_rejected() {
        let header = b"Content-Length: 67108864\r\n\r\n";
        let mut cursor = Cursor::new(&header[..]);
        let err = read_frame(&mut cursor).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn giant_header_line_rejected() {
        let mut bytes = b"Content-Length: 10\r\n".to_vec();
        bytes.extend(std::iter::repeat(b'x').take(MAX_HEADER_BYTES + 64));
        bytes.extend_from_slice(b"\r\n\r\n{}");
        let mut cursor = Cursor::new(bytes);
        let err = read_frame(&mut cursor).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn missing_content_length_rejected() {
        let bytes = b"Content-Type: application/vscode-jsonrpc\r\n\r\n{}";
        let mut cursor = Cursor::new(&bytes[..]);
        let err = read_frame(&mut cursor).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn invalid_content_length_rejected() {
        let bytes = b"Content-Length: abc\r\n\r\n";
        let mut cursor = Cursor::new(&bytes[..]);
        let err = read_frame(&mut cursor).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn case_insensitive_content_length() {
        let body = b"[1,2,3]";
        let mut bytes = Vec::new();
        write!(&mut bytes, "content-length: {}\r\n\r\n", body.len()).unwrap();
        bytes.extend_from_slice(body);
        let mut cursor = Cursor::new(bytes);
        let got = read_frame(&mut cursor).unwrap();
        assert_eq!(got, body);
    }
}
