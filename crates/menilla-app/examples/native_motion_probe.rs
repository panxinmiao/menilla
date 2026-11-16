fn main() {
    if let Err(error) = menilla_app::native::run_motion_probe() {
        eprintln!("native motion probe: {error:#}");
        std::process::exit(1);
    }
}
