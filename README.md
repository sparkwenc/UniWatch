# UniWatch

`wch` inspects a Git repository and all initialized submodules below it. It works from any directory inside any Git repository; no `Core` path or repository-name allowlist is required.

## Build

```sh
cargo build --release
```

The executable is written to `target/release/wch`.

## Usage

```text
Usage: wch [OPTIONS] <-l|-c|-i|-e <DIR>>

Options:
  -l          List all repositories
  -c          Check workspace status
  -f          Force remote refresh (with -c)
  -i          Show issue list
  -e <DIR>    Edit a repository issue file
  -h, --help  Print help
```

Options can be combined. Actions run in `-e`, `-l`, `-c`, `-i` order, matching the original command. `-e` may target any directory inside any Git repository and uses `$VISUAL`, `$EDITOR`, or `nvim`.

`wch` finds the nearest parent Git repository, recursively reads each `.gitmodules`, and builds one in-memory tree. Uninitialized submodules remain visible in `-l` and make `-c` return a non-zero status.

`wch -c` checks every repository with a bounded worker pool. Repositories whose current branch has a configured remote are fetched in parallel, then compared with their upstream. Fetches are cached for 300 seconds; set `WCH_FETCH_TTL=0` or pass `-f` to refresh every time. Set `NO_COLOR` to disable ANSI colors.

## Issue Format

Each repository may contain a `.issue` file:

```text
[PROB]
A problem without a deadline.

[TODO]
An optional task.

[TODO, 12/31/26]
A task due at the end of the given local date.
```

Timed tasks are shown first in deadline order. Malformed `TODO` or `PROB` headers are reported and make `-i` return a non-zero status.

## Test And Profile

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo bench --bench workspace
```

The benchmark creates real nested Git repositories and measures both recursive discovery and the no-network parallel check. Tune its fixture without editing code:

```sh
WCH_BENCH_REPOS=32 WCH_BENCH_ITERS=50 cargo bench --bench workspace
```

The bench profile retains line-table symbols. On macOS, profile it with `cargo instruments --bench workspace --template time`; on Linux, use `cargo flamegraph --bench workspace`.
