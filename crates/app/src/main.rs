//! pv360 — GUI editor and CLI for the pv360d daemon.

mod cli;
mod gui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "gui" {
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
        if let Err(e) = gui::run() {
            eprintln!("pv360: {e}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = cli::run(&args) {
        eprintln!("pv360: {e}");
        std::process::exit(1);
    }
}
