//! 调试辅助：逐个比对 `.gz` 与其同名 `.raw` 的 gzip 解压结果。
use std::fs;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bad = 0;
    for gz in &args {
        let raw_path = gz.replace(".gz", ".raw");
        let comp = fs::read(gz).unwrap();
        let want = fs::read(&raw_path).unwrap();
        match mynux_crawl::http::decode_body(Some("gzip"), &comp, 0) {
            Ok(got) => {
                if got == want {
                    println!("OK   {} ({} -> {})", gz, comp.len(), got.len());
                } else {
                    bad += 1;
                    println!(
                        "DIFF {} ({} -> {} want {})",
                        gz,
                        comp.len(),
                        got.len(),
                        want.len()
                    );
                }
            }
            Err(e) => {
                bad += 1;
                println!("ERR  {}: {}", gz, e);
            }
        }
    }
    std::process::exit(if bad == 0 { 0 } else { 1 });
}
