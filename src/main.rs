fn main() {
    if let Err(error) = mujic::cli::run() {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}
