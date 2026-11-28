//! Headless determinism check: runs the ten-minute scripted session and compares its hash
//! stream with the committed golden one. Exit code 0 on a match, 1 on a desync.
//!
//! Needs no GPU (the renderer's wgpu backend is an optional feature), so it builds for the
//! server and for runtimes like wasmtime (`--target wasm32-wasip1`).

fn main() {
    let start = std::time::Instant::now();
    let result = vs_game::determinism::run_check();
    let secs = start.elapsed().as_secs_f32();
    match result {
        Ok(line) => {
            println!("HASHES {line}");
            println!("PASS: matches the golden hashes ({secs:.1}s)");
        }
        Err(e) => {
            eprintln!("FAIL: {e} ({secs:.1}s)");
            std::process::exit(1);
        }
    }
}
