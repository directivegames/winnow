//! Times a scan, and a refresh of it: `cargo run --release -p winnow-core --example scan -- <folder> [threads]`.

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
            // What keeping it current costs: list the top folder again.
            let started = std::time::Instant::now();
            let change = winnow_core::watch::Change::Folder(scan.tree.root_path().to_path_buf());
            match winnow_core::refresh::refresh(&scan.tree, &[change]) {
                Ok(done) => println!(
                    "refreshed {} nodes in {:.3} s",
                    done.tree.len(),
                    started.elapsed().as_secs_f64()
                ),
                Err(err) => eprintln!("refresh: {err}"),
            }
        }
        Err(err) => eprintln!("{err}"),
    }
}
