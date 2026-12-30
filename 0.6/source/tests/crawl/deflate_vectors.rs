//! DEFLATE/gzip 解码的固件对照：全部固件由 Python 标准库 `gzip.compress`
//! 生成（level 1/6/9），解压结果必须与 `.raw` 逐字节一致。
//!
//! 覆盖：50 行英文（dynamic-Huffman 为主的典型文本）、100 KB 高重复串
//! （大量 LZ77 长匹配）、64 KB 随机字节（普遍走 stored 或 fixed 块）、空输入。

use mynux_crawl::http::decode_body;

fn check(gz: &[u8], raw: &[u8]) {
    let got = decode_body(Some("gzip"), gz, 0).expect("gzip 解压应成功");
    assert_eq!(got.len(), raw.len(), "解压长度不一致");
    assert_eq!(got, raw, "解压内容不一致");
}

macro_rules! vector {
    ($name:ident, $gz:literal, $raw:literal) => {
        #[test]
        fn $name() {
            check(include_bytes!($gz), include_bytes!($raw));
        }
    };
}

vector!(eng_level1, "data/eng_l1.gz", "data/eng_l1.raw");
vector!(eng_level6, "data/eng_l6.gz", "data/eng_l6.raw");
vector!(eng_level9, "data/eng_l9.gz", "data/eng_l9.raw");

vector!(repetitive_level1, "data/rep_l1.gz", "data/rep_l1.raw");
vector!(repetitive_level6, "data/rep_l6.gz", "data/rep_l6.raw");
vector!(repetitive_level9, "data/rep_l9.gz", "data/rep_l9.raw");

// fixed-Huffman（BTYPE=1）与 stored（BTYPE=0）专用固件：Python zlib 以
// `Z_FIXED` 策略 / level 0 生成载荷，再套 gzip 容器。
vector!(fixed_huffman_block, "data/fixed.gz", "data/fixed.raw");
vector!(stored_block, "data/stored.gz", "data/stored.raw");

vector!(random_level1, "data/rnd_l1.gz", "data/rnd_l1.raw");
vector!(random_level6, "data/rnd_l6.gz", "data/rnd_l6.raw");
vector!(random_level9, "data/rnd_l9.gz", "data/rnd_l9.raw");

#[test]
fn empty_input() {
    let got = decode_body(Some("gzip"), include_bytes!("data/empty_l9.gz"), 0).unwrap();
    assert!(got.is_empty());
}

#[test]
fn block_types_all_covered_by_traces() {
    // 逐块解析 gzip 载荷的 BTYPE，确保上述固件确实覆盖三种块类型。
    let mut seen = [false; 3];
    for gz in [
        include_bytes!("data/eng_l9.gz") as &[u8],
        include_bytes!("data/rep_l9.gz"),
        include_bytes!("data/rnd_l9.gz"),
        include_bytes!("data/fixed.gz"),
        include_bytes!("data/stored.gz"),
    ] {
        for t in block_types(&gz[10..gz.len() - 8]) {
            seen[t as usize] = true;
        }
    }
    assert!(seen[0], "固件未覆盖 stored(BTYPE=0)");
    assert!(seen[1], "固件未覆盖 fixed-Huffman(BTYPE=1)");
    assert!(seen[2], "固件未覆盖 dynamic-Huffman(BTYPE=2)");
}

/// 只解析块头（跳过块体），足够判断 BTYPE 分布。
fn block_types(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut bit = 0usize;
    let read = |bit: &mut usize, n: u32| -> u32 {
        let mut v = 0u32;
        for i in 0..n {
            let b = (data[(*bit + i as usize) / 8] >> ((*bit + i as usize) % 8)) & 1;
            v |= (b as u32) << i;
        }
        *bit += n as usize;
        v
    };
    loop {
        let bfinal = read(&mut bit, 1);
        let btype = read(&mut bit, 2) as u8;
        out.push(btype);
        match btype {
            0 => {
                bit = (bit + 7) & !7;
                let pos = bit / 8;
                let len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
                bit = (pos + 4 + len) * 8;
            }
            _ => {
                // 解码固定/动态块需要完整 Huffman 逻辑；这里只关心「是否存在」
                // 这两类块，遇到即停止后续解析（固件块数很少）。
                return out;
            }
        }
        if bfinal != 0 {
            break;
        }
    }
    out
}

/// 1 MiB 伪随机载荷按 stored 块编码后走完整 gzip 路径。
///
/// 随机数据不可压缩，真实 `gzip -9` 也会退化为 stored 块，因此这里用
/// 确定性 PRNG 在测试内构造载荷并自行封装 gzip 容器，避免把 1 MiB
/// 二进制固件提交进仓库。
#[test]
fn one_mebibyte_random_round_trip() {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut payload = Vec::with_capacity(1 << 20);
    while payload.len() < (1 << 20) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        payload.extend_from_slice(&state.to_le_bytes());
    }
    payload.truncate(1 << 20);

    // 分块 stored deflate（每块 ≤ 65535 字节）。
    let mut deflate = Vec::new();
    let chunks: Vec<&[u8]> = payload.chunks(65535).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let last = i + 1 == chunks.len();
        deflate.push(if last { 0x01 } else { 0x00 }); // BFINAL + BTYPE=00
        let len = chunk.len() as u16;
        deflate.extend_from_slice(&len.to_le_bytes());
        deflate.extend_from_slice(&(!len).to_le_bytes());
        deflate.extend_from_slice(chunk);
    }

    let mut gz = vec![0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff];
    gz.extend_from_slice(&deflate);
    gz.extend_from_slice(&crc32(&payload).to_le_bytes());
    gz.extend_from_slice(&(payload.len() as u32).to_le_bytes());

    let got = decode_body(Some("gzip"), &gz, 0).expect("1 MiB gzip 解压");
    assert_eq!(got.len(), 1 << 20);
    assert_eq!(got, payload);
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}
