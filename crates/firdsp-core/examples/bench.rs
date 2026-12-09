//! Mesure de la charge CPU de la convolution, comme dans un callback ASIO.
//! `cargo run --release -p firdsp-core --example bench [taps]`

use std::time::Instant;

use firdsp_core::convolver::PartitionedConvolver;

fn main() {
    let taps: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(65_536);
    let sr = 48_000.0;
    let seconds = 10.0;
    let ir: Vec<f32> = (0..taps).map(|i| ((i as f32 * 0.37).sin()) / (1.0 + i as f32)).collect();
    println!("Filtre de {taps} taps, 2 canaux, {sr} Hz, {seconds} s d'audio");
    println!("{:>8} {:>14} {:>16} {:>14}", "tampon", "temps réel ×", "charge 1 cœur", "pire bloc");
    for block in [32usize, 64, 128, 256, 512, 1024] {
        let mut convs: Vec<_> = (0..2).map(|_| PartitionedConvolver::new(&ir, block)).collect();
        let input: Vec<f32> = (0..block).map(|i| (i as f32 * 0.1).sin()).collect();
        let mut out = vec![0.0f32; block];
        let blocks = (sr * seconds / block as f64) as usize;
        let mut worst = 0f64;
        let t0 = Instant::now();
        for _ in 0..blocks {
            let t = Instant::now();
            for c in &mut convs {
                c.process_block(&input, &mut out);
            }
            worst = worst.max(t.elapsed().as_secs_f64());
        }
        let elapsed = t0.elapsed().as_secs_f64();
        let budget = block as f64 / sr;
        println!(
            "{block:>8} {:>14.1} {:>15.1}% {:>12.0}% du budget",
            seconds / elapsed,
            100.0 * elapsed / seconds,
            100.0 * worst / budget
        );
        std::hint::black_box(&out);
    }
}
