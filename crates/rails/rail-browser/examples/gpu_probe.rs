//! Run with scripts/gpu-probe. Chromium re-enters the binary for its helper processes.
fn main() -> std::process::ExitCode {
    if let Some(code) = rail_browser::run_subprocess_if_needed() {
        return std::process::ExitCode::from(code.clamp(0, 255) as u8);
    }
    match rail_browser::gpu_probe::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("GPU probe failed: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}
