#[cfg(target_arch = "wasm32")]
use lascaux_ui as _;

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if let Err(error) = lascaux_ui::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
