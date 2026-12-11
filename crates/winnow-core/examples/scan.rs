//! Times a scan: `cargo run --release -p winnow-core --example scan -- <folder> [threads]`.

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: scan <folder> [threads]");
    let threads: usize = args.next().map_or(0, |t| t.parse().expect("threads"));
    let progress = winnow_core::scan::Progress::new();
    match winnow_core::scan::scan(std::path::Path::new(&path), threads, &progress) {
        Ok(scan) => {
            let v = progress.view();
            println!(
                "{} files, {} folders, {} in {:.2} s (walk {:.2} s, {:.0} files/s), {} unreadable",
                v.files,
                v.dirs,
                winnow_core::format::size(scan.tree.size(0)),
                scan.seconds,
                scan.walk_seconds,
                v.files as f64 / scan.walk_seconds,
                v.skipped
            );
        }
        Err(err) => eprintln!("{err}"),
    }
}
