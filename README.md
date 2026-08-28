# UniWatch

`wch` is a simple tool for inspecting a Git repository and all its submodules recursively.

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

## Performance

Release benchmark on arm64 macOS 26.5.2 with 16 nested local repositories and 20 iterations:

| Operation | Before | Current |
| --- | ---: | ---: |
| Discovery | 272.153 ms | 1.031 ms |
| Parallel check | 97.389 ms | 41.087 ms |

Run the same benchmark with `WCH_BENCH_REPOS=16 WCH_BENCH_ITERS=20 cargo bench --bench workspace`.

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
