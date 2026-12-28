//! Answers the same script as oracle/driver.cpp, line for line.
use eduengine::heaps::{FenceValues, RingBuffer, VariableSizeAllocator};
use std::io::{BufRead, Write};
fn main() {
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut v = VariableSizeAllocator::new(1);
    let mut r = RingBuffer::new(1);
    let mut live: Vec<(u64, u64)> = vec![];
    let show = |x: Option<u64>| x.map_or(-1, |x| x as i64);
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let mut w = line.split(' ');
        let op = w.next().unwrap();
        let n: Vec<u64> = w.map(|x| x.parse().unwrap()).collect();
        match op {
            "V" => {
                v = VariableSizeAllocator::new(n[0]);
                live.clear();
                writeln!(out, "V").unwrap();
            }
            "A" => {
                let got = v.allocate(n[0]);
                if let Some(at) = got {
                    live.push((at, n[0]));
                }
                writeln!(out, "{} {}", show(got), v.free_size()).unwrap();
            }
            "F" => {
                if !live.is_empty() {
                    let i = n[0] as usize % live.len();
                    let (at, size) = live.swap_remove(i);
                    v.release(at, size);
                }
                writeln!(out, "{}", v.free_size()).unwrap();
            }
            "R" => {
                r = RingBuffer::new(n[0]);
                writeln!(out, "R").unwrap();
            }
            "S" => {
                let got = r.allocate(n[0]);
                writeln!(out, "{} {}", show(got), r.used_size()).unwrap();
            }
            "E" => {
                r.finish_frame(FenceValues { direct: n[0], compute: n[1] });
                writeln!(out, "{}", r.used_size()).unwrap();
            }
            "C" => {
                r.release_finished(FenceValues { direct: n[0], compute: n[1] });
                writeln!(out, "{}", r.used_size()).unwrap();
            }
            _ => unreachable!(),
        }
    }
}
