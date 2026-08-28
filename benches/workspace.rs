use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use uniwatch::{CheckConfig, RepositoryTree, WorkspaceCheck};

struct Fixture {
    base: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new(repositories: usize) -> Self {
        let base = std::env::temp_dir().join(format!(
            "uniwatch-bench-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("root");
        let mut repository = root.clone();
        for index in 0..repositories {
            fs::create_dir_all(&repository).unwrap();
            assert!(
                Command::new("git")
                    .args(["init", "--quiet"])
                    .arg(&repository)
                    .status()
                    .unwrap()
                    .success()
            );
            fs::write(
                repository.join(".issue"),
                format!("[PROB]\nproblem {index}\n[TODO, 12/31/99]\ntodo {index}\n"),
            )
            .unwrap();
            if index + 1 < repositories {
                let child = format!("m{index}");
                fs::write(
                    repository.join(".gitmodules"),
                    format!("[submodule \"{child}\"]\n\tpath = {child}\n"),
                )
                .unwrap();
                repository.push(child);
            }
        }
        Self { base, root }
    }

    fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.base).unwrap();
    }
}

fn main() {
    let repositories = setting("WCH_BENCH_REPOS", 16, 64);
    let iterations = setting("WCH_BENCH_ITERS", 10, 10_000);
    let fixture = Fixture::new(repositories);
    let tree = RepositoryTree::discover(fixture.root()).unwrap();
    assert_eq!(tree.repositories.len(), repositories);

    let discovery = measure(iterations, || {
        black_box(RepositoryTree::discover(black_box(fixture.root())).unwrap());
    });
    let check = measure(iterations, || {
        black_box(WorkspaceCheck::run(
            black_box(&tree),
            CheckConfig::new(false, Duration::ZERO),
        ));
    });

    println!("workspace fixture: {repositories} repositories, {iterations} iterations");
    println!(
        "discovery:      {:>10.3} ms/iteration",
        millis(discovery, iterations)
    );
    println!(
        "parallel check: {:>10.3} ms/iteration",
        millis(check, iterations)
    );
}

fn setting(name: &str, default: usize, maximum: usize) -> usize {
    std::env::var(name).map_or(default, |value| {
        value
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=maximum).contains(value))
            .unwrap_or_else(|| panic!("{name} must be an integer from 1 to {maximum}"))
    })
}

fn measure(iterations: usize, mut operation: impl FnMut()) -> Duration {
    let started = Instant::now();
    for _ in 0..iterations {
        operation();
    }
    started.elapsed()
}

fn millis(duration: Duration, iterations: usize) -> f64 {
    duration.as_secs_f64() * 1_000.0 / iterations as f64
}
