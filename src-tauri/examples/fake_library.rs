//! `cargo run --example fake_library --features fixtures -- <map>`

use std::path::PathBuf;

fn main() {
    let Some(arg) = std::env::args().nth(1) else {
        eprintln!("gebruik: fake_library <map>");
        std::process::exit(2);
    };
    let dir = PathBuf::from(arg);
    let non_empty = std::fs::read_dir(&dir)
        .map(|mut rd| rd.next().is_some())
        .unwrap_or(false);
    if non_empty {
        eprintln!(
            "{} bestaat al en is niet leeg; kies een andere map",
            dir.display()
        );
        std::process::exit(1);
    }
    pgame_launcher_lib::fixtures::make_messy_library(&dir);
    println!("Nep-bibliotheek gemaakt in {}", dir.display());
}
