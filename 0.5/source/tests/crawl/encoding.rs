//! gzip/deflate 自动解压测试（纯 Rust 解压器，无外部压缩依赖）。
//!
//! 固件由本机 .NET GzipStream/DeflateStream 压缩同一已知明文生成，base64 内嵌；
//! 解压后必须与明文逐字节一致。

use mynux_crawl::http::decode_body;

const PLAIN: &str = "Hello Mynux crawl body! 0123456789 abcdefghijklmnopqrstuvwxyz";

// .NET GzipStream 压缩 PLAIN 的产物（base64）。
const GZIP_B64: &str = "H4sIAAAAAAAACvNIzcnJV/CtzCutUEguSizPUUjKT6lUVDAwNDI2MTUzt7BUSExKTklNS8/IzMrOyc3LLygsKi4pLSuvqKwCAICShx89AAAA";
// .NET DeflateStream（raw deflate，无 zlib 头）压缩 PLAIN 的产物（base64）。
const DEFLATE_B64: &str = "80jNyclX8K3MK61QSC5KLM9RSMpPqVRUMDA0MjYxNTO3sFRITEpOSU1Lz8jMys7JzcsvKCwqLiktK6+orAIA";

fn b64(s: &str) -> Vec<u8> {
    // 仅用于测试固件；标准库 base64 未在依赖内，这里手写最小解码。
    let table: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let rev: std::collections::HashMap<u8, u8> = table
        .iter()
        .enumerate()
        .map(|(i, c)| (*c, i as u8))
        .collect();
    let clean: Vec<u8> = s.bytes().filter(|b| *b != b'=' && !b.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        let vals: Vec<u8> = chunk.iter().map(|b| rev[b]).collect();
        match vals.len() {
            4 => {
                out.push((vals[0] << 2) | (vals[1] >> 4));
                out.push(((vals[1] & 0x0f) << 4) | (vals[2] >> 2));
                out.push(((vals[2] & 0x03) << 6) | vals[3]);
            }
            3 => {
                out.push((vals[0] << 2) | (vals[1] >> 4));
                out.push(((vals[1] & 0x0f) << 4) | (vals[2] >> 2));
            }
            2 => {
                out.push((vals[0] << 2) | (vals[1] >> 4));
            }
            _ => {}
        }
    }
    out
}

#[test]
fn gzip_round_trip() {
    let raw = b64(GZIP_B64);
    let decoded = decode_body(Some("gzip"), &raw, 0).expect("gzip 解压");
    assert_eq!(String::from_utf8_lossy(&decoded), PLAIN);
}

#[test]
fn gzip_x_gzip_alias() {
    let raw = b64(GZIP_B64);
    let decoded = decode_body(Some("x-gzip"), &raw, 0).expect("x-gzip 解压");
    assert_eq!(decoded, PLAIN.as_bytes());
}

#[test]
fn deflate_round_trip_raw() {
    let raw = b64(DEFLATE_B64);
    let decoded = decode_body(Some("deflate"), &raw, 0).expect("deflate 解压");
    assert_eq!(String::from_utf8_lossy(&decoded), PLAIN);
}

#[test]
fn identity_passthrough() {
    let body = b"plain-body";
    assert_eq!(decode_body(Some("identity"), body, 0).unwrap(), body);
    assert_eq!(decode_body(None, body, 0).unwrap(), body);
    assert_eq!(decode_body(Some(""), body, 0).unwrap(), body);
}

#[test]
fn bad_gzip_magic_rejected() {
    let bad = vec![0x00, 0x01, 0x02, 0x03];
    assert!(decode_body(Some("gzip"), &bad, 0).is_err());
}

#[test]
fn corrupted_gzip_crc_rejected() {
    let mut raw = b64(GZIP_B64);
    let crc = raw.len() - 7; // CRC32 低序第 1 字节（尾 8 字节：CRC4 + ISIZE4）
    raw[crc] ^= 0xff;
    assert!(decode_body(Some("gzip"), &raw, 0).is_err());
}

#[test]
fn brotli_reported_as_unsupported() {
    let err = decode_body(Some("br"), b"whatever", 0).unwrap_err();
    assert!(format!("{err}").contains("brotli"));
}
