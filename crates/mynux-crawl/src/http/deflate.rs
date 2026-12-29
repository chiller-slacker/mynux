//! 纯 Rust 压缩响应体解压：gzip / zlib(deflate)。
//!
//! 离线环境无 flate2/miniz_oxide 等解压 crate 可用，这里实现一个只覆盖
//! HTTP 响应场景的最小 DEFLATE 解压器：支持 stored / fixed-Huffman /
//! dynamic-Huffman 块、LZ77 回溯引用；gzip 头与 CRC32 尾校验、zlib 头/尾剥离。
//! 不支持压缩流内的预定义字典（dict），也不做 brotli 解压。

use crate::error::CrawlError;

#[cfg(test)]
mod internals_test {
    use super::*;

    #[test]
    fn fixed_tree_table() {
        let lit = fixed_literal_tree();
        assert_eq!(lit.symbols[72], 120, "code for 'H'=72");
        assert_eq!(lit.counts[8], 152);
        assert_eq!(lit.counts[7], 24);
        assert_eq!(lit.counts[9], 112);
        assert_eq!(lit.codes[7], 0);
        assert_eq!(lit.codes[8], 48);
        assert_eq!(lit.codes[9], 400);
    }
}

/// 解压后输出字节上限检查：`max_body=0` 表示不限；达到上限后不允许再推入字节，
/// 超限即中止并返回 `PayloadTooLarge`（解压炸弹防护：不在整段解压后才检查长度）。
fn check_decompress_limit(out: &[u8], max_body: usize) -> Result<(), CrawlError> {
    if max_body > 0 && out.len() >= max_body {
        return Err(CrawlError::payload_too_large(format!(
            "decompressed body exceeds max_body {} bytes (anti-bomb limit hit mid-stream)",
            max_body
        )));
    }
    Ok(())
}

/// 解压 `Content-Encoding` 为 `gzip`/`x-gzip`/`deflate`/`x-deflate` 的响应体。
/// 空/`identity` 原样返回；未知编码当前原样透传（文档边界，见契约 §7）。
///
/// `max_body` 限制的是**解压后**的字节数（0=不限）：解压流式累计，一旦解压输出
/// 达到上限立即中止，不把压缩流全部解压完再判断长度。
pub fn decode_body(
    content_encoding: Option<&str>,
    body: &[u8],
    max_body: usize,
) -> Result<Vec<u8>, CrawlError> {
    let enc = match content_encoding {
        Some(e) => e.trim().to_ascii_lowercase(),
        None => return Ok(body.to_vec()),
    };
    let enc = enc.trim();
    if enc.is_empty() || enc == "identity" {
        return Ok(body.to_vec());
    }
    if enc == "gzip" || enc == "x-gzip" || enc == "gzip, deflate" || enc == "deflate, gzip" {
        // 多编码按最后/最外层顺序处理：当前引擎只发 Accept-Encoding: gzip，
        // 响应通常只带单一编码；这里兼容常见并列写法，按 gzip 先解。
        return decode_gzip(body, max_body);
    }
    if enc == "deflate" || enc == "x-deflate" {
        return decode_zlib_or_raw(body, max_body);
    }
    if enc == "br" || enc == "brotli" {
        return Err(CrawlError::bad_response(format!(
            "不支持的 Content-Encoding: {}（brotli 未实现）",
            enc
        )));
    }
    // 未知编码透传，避免破坏纯文本响应。
    Ok(body.to_vec())
}

/// 解 gzip（RFC 1952）：解析可选头字段，剥离 CRC32/ISIZE 尾，校验 CRC32。
fn decode_gzip(input: &[u8], max_body: usize) -> Result<Vec<u8>, CrawlError> {
    if input.len() < 10 {
        return Err(CrawlError::bad_response("gzip 响应体过短，缺少 10 字节头"));
    }
    if input[0] != 0x1f || input[1] != 0x8b {
        return Err(CrawlError::bad_response("gzip 魔数不正确（期望 1f 8b）"));
    }
    if input[2] != 8 {
        return Err(CrawlError::bad_response(format!(
            "gzip 压缩方法非 deflate（CM={}）",
            input[2]
        )));
    }
    let flg = input[3];
    let mut pos = 10usize;

    // FEXTRA (bit 2)
    if flg & 0b00000100 != 0 {
        if pos + 2 > input.len() {
            return Err(CrawlError::bad_response("gzip FEXTRA 截断"));
        }
        let xlen = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    // FNAME (bit 3)：NUL 结尾
    if flg & 0b00001000 != 0 {
        let end = input[pos..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| CrawlError::bad_response("gzip FNAME 缺少 NUL 结尾"))?;
        pos += end + 1;
    }
    // FCOMMENT (bit 4)
    if flg & 0b00010000 != 0 {
        let end = input[pos..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| CrawlError::bad_response("gzip FCOMMENT 缺少 NUL 结尾"))?;
        pos += end + 1;
    }
    // FHCRC (bit 1)
    if flg & 0b00000010 != 0 {
        pos += 2;
    }
    if pos + 8 > input.len() {
        return Err(CrawlError::bad_response("gzip 缺少 CRC32/ISIZE 尾"));
    }
    let deflate_body = &input[pos..input.len() - 8];
    let crc_stored = u32::from_le_bytes([
        input[input.len() - 8],
        input[input.len() - 7],
        input[input.len() - 6],
        input[input.len() - 5],
    ]);
    let out = inflate_deflate(deflate_body, max_body)?;
    let crc = crc32(&out);
    if crc != crc_stored {
        return Err(CrawlError::bad_response(format!(
            "gzip CRC32 校验失败（存储 {:#010x}，计算 {:#010x}）",
            crc_stored, crc
        )));
    }
    Ok(out)
}

/// zlib（RFC 1950）或纯 raw DEFLATE 兼容：先尝试 zlib 头，失败则按 raw deflate。
fn decode_zlib_or_raw(input: &[u8], max_body: usize) -> Result<Vec<u8>, CrawlError> {
    if input.len() >= 2 && (input[0] & 0x0f) == 8 && ((input[0] as u16 * 256 + input[1] as u16) % 31 == 0) {
        // zlib 流：剥离 2 字节头与 4 字节 Adler32 尾，解压中间 deflate 体。
        let body = &input[2..input.len().saturating_sub(4)];
        inflate_deflate(body, max_body)
    } else {
        inflate_deflate(input, max_body)
    }
}

/// CRC32（IEEE 802.3，多项式 0xEDB88320）。
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1) != 0;
            crc = (crc >> 1) ^ (if mask { 0xEDB8_8320 } else { 0 });
        }
    }
    crc ^ 0xffff_ffff
}

// ---------------------------------------------------------------------------
// DEFLATE 解压器
// ---------------------------------------------------------------------------

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
    13, 13,
];

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, CrawlError> {
        let mut out = 0u32;
        for i in 0..n {
            let byte_idx = self.bit_pos / 8;
            let bit_idx = self.bit_pos % 8;
            if byte_idx >= self.data.len() {
                return Err(CrawlError::bad_response("deflate 流截断：读取位超出数据"));
            }
            let bit = ((self.data[byte_idx] >> bit_idx) & 1) as u32;
            out |= bit << i;
            self.bit_pos += 1;
        }
        Ok(out)
    }

    fn align_byte(&mut self) {
        self.bit_pos = (self.bit_pos + 7) & !7;
    }

    fn byte_pos(&self) -> usize {
        self.bit_pos / 8
    }
}

/// 霍夫曼树：code 长度 → 前缀编码表。`code: Vec<Option<(u32, u16)>>`，索引为编码值。
struct Huffman {
    /// 每个符号对应的码字（按长度排序后的规范码），`None` 表示该长度无符号。
    symbols: Vec<u16>,
    /// 长度 1..=15 对应符号个数与起始码。
    counts: [u16; 16],
    codes: [u16; 16],
}

impl Huffman {
    /// 由长度表构建规范霍夫曼表；长度全 0 表示空树。
    fn from_lengths(lengths: &[u8]) -> Result<Self, CrawlError> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return Err(CrawlError::bad_response("deflate 霍夫曼长度超过 15"));
            }
            counts[l as usize] += 1;
        }
        let mut symbols = Vec::with_capacity(lengths.len());
        symbols.resize(lengths.len(), 0);

        // 规范码生成（RFC 1951 §3.2.2）。
        let mut code = 0u16;
        let mut codes = [0u16; 16];
        for bits in 1..=15 {
            code = (code + counts[bits - 1]) << 1;
            codes[bits] = code;
        }
        let mut next = codes;
        for (sym, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let c = next[len as usize];
            next[len as usize] += 1;
            symbols[sym] = c;
        }
        Ok(Self {
            symbols,
            counts,
            codes,
        })
    }

    /// 从位流读一个码字，返回符号。
    fn decode(&self, br: &mut BitReader) -> Result<u16, CrawlError> {
        let mut code = 0u32;
        for bits in 1..=15 {
            let bit = br.read_bits(1)?;
            code = (code << 1) | bit;
            let count = self.counts[bits] as usize;
            let start = self.codes[bits] as u32;
            if code >= start && code - start < count as u32 {
                // 反向查找：遍历符号表找匹配码（规范码唯一）。
                let target = code as u16;
                if let Some((sym, _)) = self
                    .symbols
                    .iter()
                    .enumerate()
                    .find(|(_, &c)| c == target)
                {
                    return Ok(sym as u16);
                }
            }
        }
        Err(CrawlError::bad_response(format!(
            "deflate 霍夫曼码字无法匹配（最终 code={}）",
            code
        )))
    }
}

fn inflate_deflate(input: &[u8], max_body: usize) -> Result<Vec<u8>, CrawlError> {
    let mut br = BitReader::new(input);
    let mut out: Vec<u8> = Vec::with_capacity(input.len() * 2);

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;

        match btype {
            0 => {
                // Stored：对齐字节边界，读 LEN/NLEN，原样拷贝。
                br.align_byte();
                let pos = br.byte_pos();
                if pos + 4 > input.len() {
                    return Err(CrawlError::bad_response("deflate stored 块截断"));
                }
                let len = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
                let nlen = u16::from_le_bytes([input[pos + 2], input[pos + 3]]);
                if len ^ 0xffff != nlen as usize {
                    return Err(CrawlError::bad_response("deflate stored LEN/NLEN 不匹配"));
                }
                let start = pos + 4;
                if start + len > input.len() {
                    return Err(CrawlError::bad_response("deflate stored 数据截断"));
                }
                // 解压后上限：整段进入前先判定，超限即中止（不拷贝完块再检查）。
                check_decompress_limit(&out, max_body)?;
                if max_body > 0 && out.len() + len > max_body {
                    return Err(CrawlError::payload_too_large(format!(
                        "decompressed body exceeds max_body {} bytes (anti-bomb limit hit in stored block)",
                        max_body
                    )));
                }
                out.extend_from_slice(&input[start..start + len]);
                br.bit_pos = (start + len) * 8;
            }
            1 => {
                // Fixed Huffman。
                let lit = fixed_literal_tree();
                let dist = fixed_distance_tree();
                decode_block(&mut br, &lit, &dist, &mut out, max_body)?;
            }
            2 => {
                let (lit, dist) = decode_dynamic_trees(&mut br)?;
                decode_block(&mut br, &lit, &dist, &mut out, max_body)?;
            }
            _ => return Err(CrawlError::bad_response("deflate 块类型 BTYPE=11 非法")),
        }

        if bfinal != 0 {
            break;
        }
    }
    Ok(out)
}

fn fixed_literal_tree() -> Huffman {
    let mut lengths = vec![0u8; 288];
    for i in 0..144 {
        lengths[i] = 8;
    }
    for i in 144..256 {
        lengths[i] = 9;
    }
    for i in 256..280 {
        lengths[i] = 7;
    }
    for i in 280..288 {
        lengths[i] = 8;
    }
    Huffman::from_lengths(&lengths).expect("fixed literal tree")
}

fn fixed_distance_tree() -> Huffman {
    let lengths = vec![5u8; 30];
    Huffman::from_lengths(&lengths).expect("fixed distance tree")
}

fn decode_block(
    br: &mut BitReader,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
    max_body: usize,
) -> Result<(), CrawlError> {
    loop {
        let sym = lit.decode(br)?;
        match sym {
            256 => return Ok(()),
            0..=255 => {
                check_decompress_limit(out, max_body)?;
                out.push(sym as u8);
            }
            257..=285 => {
                let li = (sym - 257) as usize;
                if li >= LENGTH_BASE.len() {
                    return Err(CrawlError::bad_response("deflate 长度码非法"));
                }
                let extra = LENGTH_EXTRA[li];
                let extra_val = br.read_bits(extra as u32)?;
                let length = LENGTH_BASE[li] as usize + extra_val as usize;
                let dsym = dist.decode(br)? as usize;
                if dsym >= DIST_BASE.len() {
                    return Err(CrawlError::bad_response("deflate 距离码非法"));
                }
                let dextra = DIST_EXTRA[dsym];
                let dextra_val = br.read_bits(dextra as u32)?;
                let distance = DIST_BASE[dsym] as usize + dextra_val as usize;
                if distance > out.len() {
                    return Err(CrawlError::bad_response(
                        "deflate 回溯距离超出已解压输出",
                    ));
                }
                // 回溯拷贝逐字节推入并复核上限：超长引用也不能在超限后继续解压。
                let start = out.len() - distance;
                for i in 0..length {
                    check_decompress_limit(out, max_body)?;
                    let b = out[start + i];
                    out.push(b);
                }
            }
            _ => return Err(CrawlError::bad_response("deflate 非法字面/长度符号")),
        }
    }
}

fn decode_dynamic_trees(br: &mut BitReader) -> Result<(Huffman, Huffman), CrawlError> {
    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;

    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut cl_lengths = vec![0u8; 19];
    for i in 0..hclen {
        let len = br.read_bits(3)? as u8;
        cl_lengths[CL_ORDER[i]] = len;
    }
    let cl_tree = Huffman::from_lengths(&cl_lengths)?;

    let mut lengths: Vec<u8> = Vec::with_capacity(hlit + hdist);
    let mut i = 0;
    while i < hlit + hdist {
        let sym = cl_tree.decode(br)?;
        match sym {
            0..=15 => {
                lengths.push(sym as u8);
                i += 1;
            }
            16 => {
                let rep = br.read_bits(2)? as usize + 3;
                let prev = *lengths.last().ok_or_else(|| {
                    CrawlError::bad_response("deflate 16 重复缺少前一长度")
                })?;
                for _ in 0..rep {
                    lengths.push(prev);
                }
                i += rep;
            }
            17 => {
                let rep = br.read_bits(3)? as usize + 3;
                lengths.resize(lengths.len() + rep, 0);
                i += rep;
            }
            18 => {
                let rep = br.read_bits(7)? as usize + 11;
                lengths.resize(lengths.len() + rep, 0);
                i += rep;
            }
            _ => return Err(CrawlError::bad_response("deflate 代码长度码非法")),
        }
    }

    let lit_lengths = lengths[..hlit].to_vec();
    let dist_lengths = lengths[hlit..hlit + hdist].to_vec();
    let lit = Huffman::from_lengths(&lit_lengths)?;
    let dist = Huffman::from_lengths(&dist_lengths)?;
    Ok((lit, dist))
}
