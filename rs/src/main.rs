mod core;

fn main() {
    let cfg = core::config::Config::load();
    println!("{} apps", cfg.apps.len());
}
