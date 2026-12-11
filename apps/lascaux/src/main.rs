#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if let Err(error) = lascaux_ui::run(Box::new(native::NativePlatform::new())) {
        eprintln!("{error}");
        std::process::exit(1);
    }

    #[cfg(target_arch = "wasm32")]
    web::start();
}
