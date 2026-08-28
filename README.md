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

`wch` finds the nearest parent Git repository, recursively reads each `.gitmodules`, and builds one in-memory tree, `wch -c` checks every repository with a bounded worker pool. Uninitialized submodules remain visible in `-l` and make `-c` return a non-zero status.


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
