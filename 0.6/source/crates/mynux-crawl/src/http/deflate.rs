//! 纯 Rust 压缩响应体解压：gzip / zlib(deflate)。
//!
//! 离线环境无 flate2/miniz_oxide 等解压 crate 可用，这里实现一个只覆盖
//! HTTP 响应场景的最小 DEFLATE 解压器：支持 stored / fixed-Huffman /
//! dynamic-Huffman 块、LZ77 回溯引用；gzip 头与 CRC32 尾校验、zlib 头/尾剥离。
//! 不支持压缩流内的预定义字典（dict），也不做 brotli 解压。

use crate::error::CrawlError;

/// 解压后输出字节上限检查：`max_body=0` 表示不限；达到上限后不允许再推入字节，
/// 超限即中止并返回 `PayloadTooLarge`（解压炸弹防护：不在整段解压后才检查长度）。
fn check_decompress_limit(
    out: &[u8],
    additional: usize,
    max_body: usize,
) -> Result<(), CrawlError> {
    if max_body > 0 && out.len().saturating_add(additional) > max_body {
        return Err(CrawlError::payload_too_large(format!(
            "decompressed body exceeds max_body {} bytes (anti-bomb limit hit mid-stream)",
            max_body
        )));
    }
    Ok(())
}

/// 按 RFC 9110 的 Content-Encoding 列表反序解码响应体；重复字段按接收顺序合并。
/// `max_body` 限制每一步的解码后大小（0=不限），避免 stacked encoding 绕过内存上限。
pub fn decode_body(
    content_encoding: Option<&str>,
    body: &[u8],
    max_body: usize,
) -> Result<Vec<u8>, CrawlError> {
    let Some(value) = content_encoding else {
        return enforce_decoded_limit(body.to_vec(), max_body);
    };
    let encodings: Vec<String> = value
        .split(',')
        .map(|encoding| encoding.trim().to_ascii_lowercase())
        .filter(|encoding| !encoding.is_empty())
        .collect();
    let mut decoded = body.to_vec();
    for encoding in encodings.iter().rev() {
        decoded = match encoding.as_str() {
            "identity" => enforce_decoded_limit(decoded, max_body)?,
            "gzip" | "x-gzip" => decode_gzip(&decoded, max_body)?,
            "deflate" | "x-deflate" => decode_zlib_or_raw(&decoded, max_body)?,
            "br" | "brotli" => {
                return Err(CrawlError::bad_response(
                    "不支持的 Content-Encoding: br（brotli 未实现）".to_string(),
                ));
            }
            other if encodings.len() == 1 => {
                // Preserve the documented single unknown-encoding passthrough.
                let _ = other;
                enforce_decoded_limit(decoded, max_body)?
            }
            other => {
                return Err(CrawlError::bad_response(format!(
                    "不支持的 Content-Encoding: {other}"
                )));
            }
        };
    }
    enforce_decoded_limit(decoded, max_body)
}

fn enforce_decoded_limit(body: Vec<u8>, max_body: usize) -> Result<Vec<u8>, CrawlError> {
    if max_body > 0 && body.len() > max_body {
        return Err(CrawlError::payload_too_large(format!(
            "body {} bytes exceeds max_body {}",
            body.len(),
            max_body
        )));
    }
    Ok(body)
}

/// 解 gzip（RFC 1952）：支持连接的多个 member，每个 member 独立校验 CRC32/ISIZE。
fn decode_gzip(input: &[u8], max_body: usize) -> Result<Vec<u8>, CrawlError> {
    let mut offset = 0usize;
    let mut output = Vec::new();
    let mut members = 0usize;
    while offset < input.len() {
        let member = &input[offset..];
        members += 1;
        if member.len() < 18 {
            return Err(CrawlError::bad_response(format!(
                "gzip member 响应体过短（{} 字节）",
                member.len()
            )));
        }
        if member[0] != 0x1f || member[1] != 0x8b {
            return Err(CrawlError::bad_response("gzip 魔数不正确（期望 1f 8b）"));
        }
        if member[2] != 8 {
            return Err(CrawlError::bad_response(format!(
                "gzip 压缩方法非 deflate（CM={}）",
                member[2]
            )));
        }
        let flg = member[3];
        if flg & 0b1110_0000 != 0 {
            return Err(CrawlError::bad_response("gzip 头部保留 flag 非零"));
        }
        let mut pos = 10usize;
        let short = || CrawlError::bad_response("gzip 头部字段截断");
        if flg & 0b0000_0100 != 0 {
            if pos + 2 > member.len() {
                return Err(short());
            }
            let xlen = u16::from_le_bytes([member[pos], member[pos + 1]]) as usize;
            pos += 2;
            if pos + xlen > member.len() {
                return Err(short());
            }
            pos += xlen;
        }
        for (flag, field_name) in [(0b0000_1000, "FNAME"), (0b0001_0000, "FCOMMENT")] {
            if flg & flag != 0 {
                let tail = member.get(pos..).ok_or_else(short)?;
                let end = tail.iter().position(|&byte| byte == 0).ok_or_else(|| {
                    CrawlError::bad_response(format!("gzip {field_name} 缺少 NUL 结尾"))
                })?;
                pos += end + 1;
            }
        }
        if flg & 0b0000_0010 != 0 {
            let header_end = pos.checked_add(2).ok_or_else(short)?;
            let header_crc = member.get(pos..header_end).ok_or_else(short)?;
            // RFC 1952 FHCRC is the low 16 bits of CRC32 over the preceding header.
            if crc32(&member[..pos]) as u16 != u16::from_le_bytes([header_crc[0], header_crc[1]]) {
                return Err(CrawlError::bad_response("gzip FHCRC 校验失败"));
            }
            pos = header_end;
        }
        if pos + 8 > member.len() {
            return Err(CrawlError::bad_response("gzip 缺少 CRC32/ISIZE 尾"));
        }
        // Pass the remainder including the trailer and any following members;
        // the inflater stops at DEFLATE's final block and reports its byte count.
        let (member_output, consumed) = inflate_deflate_member(&member[pos..], max_body)?;
        let trailer = pos + consumed;
        if trailer + 8 > member.len() {
            return Err(CrawlError::bad_response("gzip 缺少完整 CRC32/ISIZE 尾"));
        }
        let crc_stored = u32::from_le_bytes(member[trailer..trailer + 4].try_into().unwrap());
        let isize_stored = u32::from_le_bytes(member[trailer + 4..trailer + 8].try_into().unwrap());
        let crc = crc32(&member_output);
        if crc != crc_stored {
            return Err(CrawlError::bad_response(format!(
                "gzip CRC32 校验失败（存储 {:#010x}，计算 {:#010x}）",
                crc_stored, crc
            )));
        }
        if member_output.len() as u32 != isize_stored {
            return Err(CrawlError::bad_response(format!(
                "gzip ISIZE 校验失败（存储 {}，实际 {}）",
                isize_stored,
                member_output.len()
            )));
        }
        check_decompress_limit(&output, member_output.len(), max_body)?;
        output.extend_from_slice(&member_output);
        offset += trailer + 8;
    }
    if members == 0 && !input.is_empty() {
        return Err(CrawlError::bad_response("gzip stream has no valid member"));
    }
    Ok(output)
}

/// zlib（RFC 1950）或纯 raw DEFLATE 兼容：先尝试 zlib 头，失败则按 raw deflate。
fn decode_zlib_or_raw(input: &[u8], max_body: usize) -> Result<Vec<u8>, CrawlError> {
    if input.len() >= 2
        && (input[0] & 0x0f) == 8
        && ((input[0] as u16 * 256 + input[1] as u16) % 31 == 0)
    {
        // zlib 至少需要 2-byte header + 1-byte DEFLATE payload + 4-byte Adler32.
        if input.len() < 7 {
            return Err(CrawlError::bad_response("zlib 响应体过短"));
        }
        // zlib 流：剥离 2 字节头与 4 字节 Adler32 尾，解压中间 deflate 体。
        let body = &input[2..input.len() - 4];
        inflate_deflate(body, max_body)
    } else {
        inflate_deflate(input, max_body)
    }
}

/// CRC32（IEEE 802.3，多项式 0xEDB88320）。
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut crc: u32 = 0xffff_ffff;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

// ---------------------------------------------------------------------------
// DEFLATE 解压器
// ---------------------------------------------------------------------------

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// 快速查表位宽上限：不超过该长度的码字走 O(1) 查表，更长的回退到逐位比较。
const FAST_BITS: u32 = 10;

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

    /// 读取 `n` 位（LSB 优先）但不前进；剩余位数不足时返回 `None`。
    fn peek_bits(&self, n: u32) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        if self.bit_pos + n as usize > self.data.len() * 8 {
            return None;
        }
        let byte_idx = self.bit_pos / 8;
        let bit_idx = self.bit_pos % 8;
        let need = (bit_idx + n as usize + 7) / 8; // 最多 3 字节（n<=10）
        let mut acc = 0u64;
        for k in 0..need {
            acc |= (*self.data.get(byte_idx + k)? as u64) << (8 * k);
        }
        Some(((acc >> bit_idx) & ((1u64 << n) - 1)) as u32)
    }

    fn skip(&mut self, n: u32) {
        self.bit_pos += n as usize;
    }

    fn align_byte(&mut self) {
        self.bit_pos = (self.bit_pos + 7) & !7;
    }

    fn byte_pos(&self) -> usize {
        self.bit_pos / 8
    }
}

/// 一个规范霍夫曼解码表。
///
/// DEFLATE 的码字在字节流里按**高位在前**打包（RFC 1951 §3.1.1），而 `BitReader`
/// 按低位在前逐位读取，因此单步 `code = (code << 1) | bit` 累积出的值正好等于
/// 规范码本身。规范码生成必须把长度 0 的符号排除在 `bl_count[0]` 之外，否则整张
/// 表会被零长符号数目抬偏（这正是 0.5 版 dynamic-Huffman 全部失败的根因）。
struct Huffman {
    /// 每个长度下第一个码字（规范码起点）。
    first_code: [u16; 16],
    /// 每个长度下第一个符号在按 (长度, 符号值) 排序后的序号。
    first_index: [u16; 16],
    /// 按 (长度, 符号值) 排序的符号表。
    sorted: Vec<u16>,
    /// 长度 1..=15 的符号计数。
    counts: [u16; 16],
    /// 快速查表：`table[低 FAST_BITS 位] = (符号 << 4) | 码长`，码长 0 表示无效项。
    table: Vec<u16>,
    /// 表内最大可解长度（`<= FAST_BITS`）。
    fast_len: u32,
}

impl Huffman {
    /// 由长度表构建规范霍夫曼表；长度全 0 得到空表（任何解码都失败）。
    fn from_lengths(lengths: &[u8]) -> Result<Self, CrawlError> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return Err(CrawlError::bad_response("deflate 霍夫曼长度超过 15"));
            }
            counts[l as usize] += 1;
        }
        // 零长符号（不存在）不参与码字分配。
        let mut bl_count = counts;
        bl_count[0] = 0;

        // 规范码生成（RFC 1951 §3.2.2）：next_code[bits] = (next_code[bits-1] + bl_count[bits-1]) << 1
        let mut first_code = [0u16; 16];
        let mut code = 0u16;
        for bits in 1..=15 {
            code = (code + bl_count[bits - 1]) << 1;
            first_code[bits] = code;
        }
        // 越界检测：码字总量超过该长度可容纳的空间即为非法表。
        let total: u32 = (1..=15)
            .map(|b| bl_count[b] as u32 * (1u32 << (15 - b)))
            .sum();
        if total > (1u32 << 15) {
            return Err(CrawlError::bad_response("deflate 霍夫曼表过度订阅"));
        }

        let mut first_index = [0u16; 16];
        let mut acc = 0u16;
        for bits in 1..=15 {
            first_index[bits] = acc;
            acc += bl_count[bits];
        }

        // 按 (长度, 符号) 排序，等价于逐一扫描长度 1..=15。
        let mut sorted = Vec::with_capacity(acc as usize);
        for bits in 1..=15u8 {
            for (sym, &len) in lengths.iter().enumerate() {
                if len == bits {
                    sorted.push(sym as u16);
                }
            }
        }

        // 快速查表：把长度 ≤ fast_len 的码字铺进 2^fast_len 个槽位。
        let max_len = (1..=15).filter(|b| bl_count[*b] > 0).max().unwrap_or(0) as u32;
        let fast_len = max_len.min(FAST_BITS);
        let mut table: Vec<u16> = Vec::new();
        if fast_len > 0 {
            let size = 1usize << fast_len;
            table = vec![0u16; size];
            let mut next = first_code;
            let mut cursor = 0usize;
            for bits in 1..=15u8 {
                let n = bl_count[bits as usize] as usize;
                for _ in 0..n {
                    let sym = sorted[cursor];
                    cursor += 1;
                    let code = next[bits as usize];
                    next[bits as usize] += 1;
                    if (bits as u32) > fast_len {
                        continue;
                    }
                    // 码字在字节流中高位在前，LSB 读取到的低 bits 位是其反转。
                    let rev = reverse_low_bits(code, bits as u32) as usize;
                    let stride = 1usize << bits;
                    let mut idx = rev;
                    while idx < size {
                        table[idx] = (sym << 4) | bits as u16;
                        idx += stride;
                    }
                }
            }
        }

        Ok(Self {
            first_code,
            first_index,
            sorted,
            counts,
            table,
            fast_len,
        })
    }

    /// 从位流读一个码字，返回符号。
    fn decode(&self, br: &mut BitReader) -> Result<u16, CrawlError> {
        // 快路径：一次取 fast_len 位查表。
        if self.fast_len > 0 {
            if let Some(window) = br.peek_bits(self.fast_len) {
                let entry = self.table[(window & ((1u32 << self.fast_len) - 1)) as usize];
                let len = (entry & 0x0f) as u32;
                if len > 0 {
                    br.skip(len);
                    return Ok(entry >> 4);
                }
            }
        }
        // 慢路径：逐位累积规范码。
        let mut code = 0u32;
        for bits in 1..=15u32 {
            let bit = br.read_bits(1)?;
            code = (code << 1) | bit;
            let count = self.counts[bits as usize] as u32;
            if count == 0 {
                continue;
            }
            let start = self.first_code[bits as usize] as u32;
            if code >= start && code - start < count {
                let idx = self.first_index[bits as usize] as usize + (code - start) as usize;
                return Ok(self.sorted[idx]);
            }
        }
        Err(CrawlError::bad_response(format!(
            "deflate 霍夫曼码字无法匹配（最终 code={}）",
            code
        )))
    }
}

/// 取 `value` 的低 `bits` 位并反转顺序。
fn reverse_low_bits(value: u16, bits: u32) -> u16 {
    let mut out = 0u16;
    for i in 0..bits {
        if value & (1 << i) != 0 {
            out |= 1 << (bits - 1 - i);
        }
    }
    out
}

fn inflate_deflate(input: &[u8], max_body: usize) -> Result<Vec<u8>, CrawlError> {
    inflate_deflate_member(input, max_body).map(|(output, _consumed)| output)
}

fn inflate_deflate_member(input: &[u8], max_body: usize) -> Result<(Vec<u8>, usize), CrawlError> {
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
                if (len as u16) ^ 0xffff != nlen {
                    return Err(CrawlError::bad_response("deflate stored LEN/NLEN 不匹配"));
                }
                let start = pos + 4;
                if start + len > input.len() {
                    return Err(CrawlError::bad_response("deflate stored 数据截断"));
                }
                if max_body > 0 && out.len().saturating_add(len) > max_body {
                    return Err(CrawlError::payload_too_large(format!(
                        "decompressed body exceeds max_body {} bytes (anti-bomb limit hit in stored block)",
                        max_body
                    )));
                }
                out.extend_from_slice(&input[start..start + len]);
                br.bit_pos = (start + len) * 8;
            }
            1 => {
                // Fixed Huffman（码表静态，只构建一次）。
                let (lit, dist) = fixed_trees();
                decode_block(&mut br, lit, dist, &mut out, max_body)?;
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
    let consumed_bytes = br.byte_pos() + usize::from(br.bit_pos % 8 != 0);
    Ok((out, consumed_bytes))
}

fn fixed_trees() -> (&'static Huffman, &'static Huffman) {
    use std::sync::OnceLock;
    static TREES: OnceLock<(Huffman, Huffman)> = OnceLock::new();
    let (lit, dist) = TREES.get_or_init(|| {
        let mut lengths = [0u8; 288];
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
        let lit = Huffman::from_lengths(&lengths).expect("fixed literal tree");
        let dist = Huffman::from_lengths(&[5u8; 30]).expect("fixed distance tree");
        (lit, dist)
    });
    (lit, dist)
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
            0..=255 => {
                check_decompress_limit(out, 1, max_body)?;
                out.push(sym as u8);
            }
            256 => return Ok(()),
            257..=285 => {
                let li = (sym - 257) as usize;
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
                    return Err(CrawlError::bad_response("deflate 回溯距离超出已解压输出"));
                }
                if max_body > 0 && out.len().saturating_add(length) > max_body {
                    return Err(CrawlError::payload_too_large(format!(
                        "decompressed body exceeds max_body {} bytes (anti-bomb limit hit in match copy)",
                        max_body
                    )));
                }
                let start = out.len() - distance;
                for i in 0..length {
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
    let mut cl_lengths = [0u8; 19];
    for &slot in CL_ORDER.iter().take(hclen) {
        cl_lengths[slot] = br.read_bits(3)? as u8;
    }
    let cl_tree = Huffman::from_lengths(&cl_lengths)?;

    let total = hlit + hdist;
    let mut lengths: Vec<u8> = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = cl_tree.decode(br)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths
                    .last()
                    .ok_or_else(|| CrawlError::bad_response("deflate 16 重复缺少前一长度"))?;
                let rep = br.read_bits(2)? as usize + 3;
                if lengths.len() + rep > total {
                    return Err(CrawlError::bad_response("deflate 代码长度重复越界"));
                }
                lengths.resize(lengths.len() + rep, prev);
            }
            17 => {
                let rep = br.read_bits(3)? as usize + 3;
                if lengths.len() + rep > total {
                    return Err(CrawlError::bad_response("deflate 代码长度重复越界"));
                }
                lengths.resize(lengths.len() + rep, 0);
            }
            18 => {
                let rep = br.read_bits(7)? as usize + 11;
                if lengths.len() + rep > total {
                    return Err(CrawlError::bad_response("deflate 代码长度重复越界"));
                }
                lengths.resize(lengths.len() + rep, 0);
            }
            _ => return Err(CrawlError::bad_response("deflate 代码长度码非法")),
        }
    }

    let lit = Huffman::from_lengths(&lengths[..hlit])?;
    let dist = Huffman::from_lengths(&lengths[hlit..total])?;
    Ok((lit, dist))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与 Python `gzip.compress(data, level)` 产出的真实 gzip 流比对。
    fn gunzip(comp: &[u8]) -> Vec<u8> {
        decode_body(Some("gzip"), comp, 0).expect("gzip 解压应成功")
    }

    /// 固定测试夹具：50 行英文（level 9）。由 Python `gzip.compress(data, 9)` 生成（mtime 固定）。
    fn fixture_english_l9() -> (Vec<u8>, Vec<u8>) {
        let raw = english_text();
        (GZIP_ENG_L9.to_vec(), raw)
    }

    fn english_text() -> Vec<u8> {
        let mut s = String::new();
        for i in 0..50 {
            s.push_str(&format!(
                "line {}: the quick brown fox jumps over the lazy dog {}\n",
                i,
                i * 7 % 13
            ));
        }
        s.into_bytes()
    }

    /// `python3 -c "import gzip;open('x','wb').write(gzip.compress(open('raw','rb').read(),9))"`
    const GZIP_ENG_L9: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x7c, 0x08, 0x30, 0x6b, 0x02, 0xff, 0x9d, 0xd6, 0xc9, 0x4d, 0x04,
        0x31, 0x14, 0x45, 0xd1, 0x3d, 0x51, 0x38, 0x84, 0xfa, 0x83, 0x27, 0xb2, 0x61, 0x28, 0xa0,
        0xa1, 0xe8, 0x82, 0x86, 0x66, 0x8a, 0x1e, 0x81, 0x9d, 0xc0, 0xbf, 0x6b, 0xeb, 0xca, 0xd2,
        0xd3, 0x91, 0xe5, 0xed, 0x70, 0x5c, 0xd3, 0x72, 0x99, 0xde, 0x1f, 0xd6, 0xf4, 0x7a, 0x3e,
        0xdc, 0x3c, 0xa5, 0xeb, 0xd3, 0xfe, 0x79, 0x4c, 0x77, 0xfb, 0x57, 0x7a, 0x3c, 0x3f, 0xbf,
        0xbc, 0xa5, 0xfd, 0x63, 0x3d, 0xfd, 0x1f, 0x6f, 0x57, 0x3f, 0xdf, 0xe9, 0x76, 0xbf, 0x4f,
        0xcb, 0xc5, 0xf6, 0x57, 0x49, 0xac, 0xaa, 0xa3, 0xd2, 0x58, 0x25, 0xa3, 0xb2, 0x58, 0xd5,
        0x46, 0xe5, 0xb1, 0x4a, 0x47, 0x95, 0x63, 0x55, 0x1f, 0x55, 0x89, 0x55, 0x36, 0xaa, 0x1a,
        0x5c, 0x63, 0x4e, 0xdf, 0x62, 0x99, 0x8f, 0xaa, 0x07, 0x2f, 0x9b, 0xdb, 0x4b, 0x90, 0x47,
        0x9e, 0x59, 0xd0, 0x87, 0xcc, 0xf9, 0x25, 0x28, 0xa4, 0xcc, 0xcc, 0x18, 0x62, 0x47, 0x8a,
        0x25, 0x23, 0xc6, 0x52, 0x90, 0x63, 0xa9, 0x08, 0xb2, 0x34, 0x24, 0x59, 0x3a, 0xa2, 0xac,
        0x0b, 0xb3, 0xac, 0x82, 0x30, 0xab, 0x32, 0xcd, 0x6a, 0x48, 0xb3, 0x3a, 0xd3, 0xac, 0x19,
        0x69, 0xd6, 0x82, 0x34, 0x6b, 0x65, 0x6f, 0x72, 0x43, 0x9a, 0xb5, 0x23, 0xcd, 0xb6, 0x20,
        0xcd, 0x26, 0x48, 0xb3, 0x29, 0xd2, 0x6c, 0xc6, 0x34, 0x9b, 0x23, 0xcd, 0x96, 0x99, 0x66,
        0x2b, 0x48, 0xb3, 0x55, 0xa6, 0xd9, 0x1a, 0xd2, 0x6c, 0x1d, 0x69, 0xf6, 0x05, 0x69, 0x76,
        0x41, 0x9a, 0x5d, 0xd9, 0x1f, 0xc3, 0x90, 0x66, 0x77, 0xa4, 0xd9, 0x33, 0xd2, 0xec, 0x85,
        0x69, 0xf6, 0x8a, 0x34, 0x7b, 0x63, 0x9a, 0xbd, 0x47, 0x35, 0xff, 0x02, 0xe3, 0x24, 0xc4,
        0x00, 0xbf, 0x0a, 0x00, 0x00,
    ];

    /// 按 DEFLATE 位序（码字高位在前、字节内低位在前）打包位串。
    fn pack_bits(bits: &str) -> Vec<u8> {
        let mut data = vec![0u8; (bits.len() + 7) / 8];
        for (i, c) in bits.chars().enumerate() {
            if c == '1' {
                data[i / 8] |= 1 << (i % 8);
            }
        }
        data
    }

    fn code_bits(code: u16, len: u32) -> String {
        (0..len)
            .rev()
            .map(|i| if (code >> i) & 1 == 1 { '1' } else { '0' })
            .collect()
    }

    #[test]
    fn huffman_canonical_codes_skip_zero_lengths() {
        // 5 个符号：符号 0 不存在（长度 0），1/2/3/4 的长度为 1/2/3/3。
        let lengths = [0u8, 1, 2, 3, 3];
        let h = Huffman::from_lengths(&lengths).unwrap();
        assert_eq!(h.first_code[1], 0);
        assert_eq!(h.first_code[2], 2); // (0 + 1) << 1
        assert_eq!(h.first_code[3], 6); // (2 + 1) << 1
        assert_eq!(h.sorted, vec![1u16, 2, 3, 4]);
        assert_eq!(h.first_index[1], 0);
        assert_eq!(h.first_index[2], 1);
        assert_eq!(h.first_index[3], 2);
        assert_eq!(h.counts[0], 1, "零长符号仍计入原始 counts，但不参与码分配");
    }

    #[test]
    fn huffman_decodes_all_codes() {
        // 码字：符号0=0(1位)、1=10(2位)、2=110、3=111（各 3 位）。
        let lengths = [1u8, 2, 3, 3];
        let h = Huffman::from_lengths(&lengths).unwrap();
        let bits = format!(
            "{}{}{}{}",
            code_bits(0, 1),
            code_bits(0b10, 2),
            code_bits(0b110, 3),
            code_bits(0b111, 3)
        );
        let data = pack_bits(&bits);
        let mut br = BitReader::new(&data);
        assert_eq!(h.decode(&mut br).unwrap(), 0);
        assert_eq!(h.decode(&mut br).unwrap(), 1);
        assert_eq!(h.decode(&mut br).unwrap(), 2);
        assert_eq!(h.decode(&mut br).unwrap(), 3);
    }

    #[test]
    fn huffman_rejects_oversubscribed_table() {
        // 三个 1 位码 → Kraft 和 1.5 > 1，非法。
        assert!(Huffman::from_lengths(&[1u8, 1, 1]).is_err());
    }

    #[test]
    fn huffman_single_symbol_table_is_accepted() {
        // 只有 1 个 1 位码（码字 0）：DEFLATE 允许不完整表，位 0 命中符号 0，位 1 为非法码。
        let h = Huffman::from_lengths(&[1u8, 0, 0]).unwrap();
        let data = pack_bits("0");
        let mut br = BitReader::new(&data);
        assert_eq!(h.decode(&mut br).unwrap(), 0);

        let data = pack_bits("1");
        let mut br = BitReader::new(&data);
        assert!(h.decode(&mut br).is_err());
    }

    #[test]
    fn fixed_huffman_literal_decode() {
        // BTYPE=1 固定块：`bfinal=1` + `btype=01` + 8 位 'H'(0x48→固定码 0x78) + 7 位 EOB(256)。
        // 该字节串经 Python `zlib.decompress(b, -15)` 验证得 b"H"。
        let data = [0xf3u8, 0x00, 0x00];
        let out = inflate_deflate(&data, 0).unwrap();
        assert_eq!(out, b"H");
    }

    #[test]
    fn stored_block_roundtrip() {
        // BTYPE=0：bfinal=1, btype=00, 对齐后 LEN/NLEN + 数据。
        let payload = b"hello stored";
        let mut data = vec![0x01u8]; // bfinal=1, btype=00
        data.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        data.extend_from_slice(&(!(payload.len() as u16)).to_le_bytes());
        data.extend_from_slice(payload);
        assert_eq!(inflate_deflate(&data, 0).unwrap(), payload);
    }

    #[test]
    fn stored_block_len_nlen_mismatch_rejected() {
        let mut data = vec![0x01u8];
        data.extend_from_slice(&3u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(b"abc");
        assert!(inflate_deflate(&data, 0).is_err());
    }

    #[test]
    fn max_body_limits_decompressed_size() {
        let payload = vec![b'x'; 1000];
        let mut data = vec![0x01u8];
        data.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        data.extend_from_slice(&(!(payload.len() as u16)).to_le_bytes());
        data.extend_from_slice(&payload);
        let err = inflate_deflate(&data, 10).unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::PayloadTooLarge);
    }

    #[test]
    fn decompressed_body_exactly_at_limit_is_accepted() {
        let payload = b"exactly ten";
        let len = payload.len() as u16;
        let mut data = vec![0x01u8];
        data.extend_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&(!len).to_le_bytes());
        data.extend_from_slice(payload);
        assert_eq!(inflate_deflate(&data, payload.len()).unwrap(), payload);
    }

    #[test]
    fn crc32_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn gzip_rejects_short_and_bad_magic() {
        assert!(decode_body(Some("gzip"), b"short", 0).is_err());
        let mut bad = vec![0u8; 20];
        bad[0] = 0x1f;
        bad[1] = 0x8c;
        assert!(decode_body(Some("gzip"), &bad, 0).is_err());
    }

    #[test]
    fn identity_and_unknown_encodings_pass_through() {
        let body = b"\x00\x01raw";
        assert_eq!(decode_body(None, body, 0).unwrap(), body);
        assert_eq!(decode_body(Some("identity"), body, 0).unwrap(), body);
        assert_eq!(decode_body(Some("weird"), body, 0).unwrap(), body);
        assert!(decode_body(Some("br"), body, 0).is_err());
    }

    #[test]
    fn identity_and_unknown_encodings_obey_body_limit() {
        let body = b"abc";
        assert_eq!(decode_body(None, body, 3).unwrap(), body);
        assert_eq!(decode_body(Some("identity"), body, 3).unwrap(), body);
        for encoding in [None, Some("identity"), Some("unknown")] {
            let err = decode_body(encoding, body, 2).unwrap_err();
            assert_eq!(err.kind, crate::error::ErrorKind::PayloadTooLarge);
        }
    }

    #[test]
    fn zlib_and_raw_deflate() {
        // 由 Python `zlib.compress(b"abcabcabc")` 生成。
        let zlib_stream = [
            0x78u8, 0x9c, 0x4b, 0x4c, 0x4a, 0x4e, 0x04, 0x23, 0x00, 0x11, 0x3d, 0x03, 0x73,
        ];
        assert_eq!(
            decode_body(Some("deflate"), &zlib_stream, 0).unwrap(),
            b"abcabcabc"
        );
        // 去掉 2 字节头 + 4 字节尾即 raw deflate。
        let raw = &zlib_stream[2..zlib_stream.len() - 4];
        assert_eq!(decode_body(Some("deflate"), raw, 0).unwrap(), b"abcabcabc");
    }

    #[test]
    fn gzip_english_fixture_roundtrip() {
        let (comp, raw) = fixture_english_l9();
        assert_eq!(gunzip(&comp), raw);
    }

    #[test]
    fn gzip_empty_input() {
        // 空输入：30 行英文夹具之外的独立夹具，`gzip.compress(b"", 9)`。
        let comp = [
            0x1fu8, 0x8b, 0x08, 0x00, 0x7c, 0x08, 0x30, 0x6b, 0x02, 0xff, 0x03, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(gunzip(&comp), Vec::<u8>::new());
    }

    #[test]
    fn gzip_crc_mismatch_rejected() {
        let (mut comp, _) = fixture_english_l9();
        let n = comp.len();
        comp[n - 8] ^= 0xff;
        assert!(decode_body(Some("gzip"), &comp, 0).is_err());
    }

    #[test]
    fn gzip_isize_mismatch_rejected() {
        let (mut comp, raw) = fixture_english_l9();
        let n = comp.len();
        let wrong = (raw.len() as u32 + 1).to_le_bytes();
        comp[n - 4..].copy_from_slice(&wrong);
        assert!(decode_body(Some("gzip"), &comp, 0).is_err());
    }

    #[test]
    fn gzip_with_all_optional_header_fields() {
        // 手工在真实 gzip 流里插入 FEXTRA/FNAME/FCOMMENT，验证头字段跳过。
        let (comp, raw) = fixture_english_l9();
        let mut with_fields = Vec::new();
        with_fields.extend_from_slice(&comp[..10]);
        with_fields[3] |= 0b0000_0100 | 0b0000_1000 | 0b0001_0000; // FEXTRA|FNAME|FCOMMENT
        with_fields.extend_from_slice(&[0x04, 0x00, 0x41, 0x42, 0x43, 0x44]); // XLEN=4
        with_fields.extend_from_slice(b"name.txt\0");
        with_fields.extend_from_slice(b"a comment\0");
        with_fields.extend_from_slice(&comp[10..]);
        assert_eq!(gunzip(&with_fields), raw);
    }
}
