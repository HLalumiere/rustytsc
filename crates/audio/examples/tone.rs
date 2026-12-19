//! Play a 440 Hz tone through the player, fed in 10 ms blocks as the server sends them,
//! and print the output, the buffer's target and fill, and the device's delay each second.
//!
//!   cargo run -p audio --example tone [seconds] [buffer ms]
//!
//! `RUSTYTSC_AUDIO_OUTPUT=pulse` (or `pipewire`) picks the output.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let seconds: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(10);
    let target_ms: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(audio::DEFAULT_TARGET_MS);
    let stats = Arc::new(audio::Stats::default());
    let rate = 44_100;
    let player = match audio::Player::open(audio::Config { rate, channels: 2, target_ms }, stats.clone()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    println!("through {}", player.output_name());
    let block = rate as usize / 100;
    let start = Instant::now();
    let mut n = 0usize;
    for k in 0..seconds * 100 {
        let samples: Vec<i16> = (0..block)
            .flat_map(|i| {
                let v = (8000.0 * (2.0 * std::f64::consts::PI * 440.0 * (n + i) as f64 / f64::from(rate)).sin()) as i16;
                [v, v]
            })
            .collect();
        n += block;
        player.play(&samples);
        if k % 100 == 99 {
            println!(
                "{:>3} s: buffer {} of {} ms, device {} ms, {} underrun(s)",
                (k + 1) / 100,
                stats.fill_ms.load(Relaxed),
                stats.target_ms.load(Relaxed),
                stats.device_ms.load(Relaxed),
                stats.underruns.load(Relaxed)
            );
        }
        let next = start + Duration::from_millis((k + 1) * 10);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
