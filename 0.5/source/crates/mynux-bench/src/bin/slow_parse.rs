use std::env;
use std::fs;
use std::time::Instant;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: mynux-slow-parse <file> <iterations>");
        std::process::exit(2);
    }
    let source = fs::read_to_string(&args[1]).unwrap_or_else(|e| {
        eprintln!("read failed: {e}");
        std::process::exit(2);
    });
    let iterations: usize = args[2].parse().unwrap_or(0);
    let mut samples = Vec::with_capacity(iterations);
    let mut errors = 0usize;
    for _ in 0..iterations {
        let start = Instant::now();
        let result = mynux_parser::parse_program(&source);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        errors += usize::from(result.is_err());
    }
    samples.sort_by(f64::total_cmp);
    let median = samples.get(samples.len() / 2).copied().unwrap_or(0.0);
    let max = samples.last().copied().unwrap_or(0.0);
    println!(
        "{{\"iterations\":{},\"errors\":{},\"median_ms\":{:.6},\"max_ms\":{:.6},\"samples_ms\":[{}]}}",
        iterations,
        errors,
        median,
        max,
        samples.iter().map(|v| format!("{v:.6}")).collect::<Vec<_>>().join(",")
    );
}
