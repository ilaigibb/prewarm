# prewarm

A new Git worktree has no build output, so its first `cargo build` compiles everything. prewarm starts it from a copy of another worktree's output, so only what differs compiles.

```sh
cargo install --git https://github.com/ilaigibb/prewarm
prewarm cargo test
```

On a file system that shares blocks between copies (ReFS Dev Drive, Btrfs, XFS), the copy takes no disk space until one side changes.

## What it does

1. It lists the repository's other worktrees. In a submodule, it lists the parent's.
2. It picks the one that leaves the fewest crates to compile. When that one is compiling, it waits as long as the difference is worth.
3. It copies the output while holding Cargo's own lock, so it never copies a half-written file.
4. It gives each file that is the same in both worktrees the same time, and points recorded paths at the new worktree. Cargo then finds those crates compiled.
5. It runs `rustc` through itself, so that incremental data works in any folder.

When a rebase or merge moves the lockfile or a submodule, it looks again. It replaces the output when another worktree leaves at least five fewer crates to compile, and compiles none that are ready here.

It copies nothing into a worktree where Cargo also built in another folder, such as `target/release`. A copy changes the times of files, and Cargo would then miss changes in that folder.

## Commands

`prewarm help` lists them. `prewarm cargo <args...>` works in any repository. `build`, `test` and `check` also share crates with your programs, which needs settings.

## Huge crates

Several large compiles at once can need more memory than there is, and then each takes many times as long. Set `PREWARM_GATE` to a folder that every build on the computer shares, and put a `gate.json` in it:

```json
{ "limit": 5000, "crates": { "engine": 3700, "engine test": 4800, "app check": 2000 } }
```

The crates it names wait for each other, over all checkouts and builds, so that those that compile together need at most `limit` MB. One alone may always compile. Names have `_` for `-`, then ` test` for a crate's tests, then ` check` when no machine code is made. Any other crate never waits, and takes the job of one that does.

## Settings

`prewarm.toml`, at the top of the repository. Everything is optional.

```toml
# Where Cargo builds, in each checkout. The default is "target".
target-dir = "target/dev"
# Folders in it to copy besides Cargo's own, such as a code generator's cache.
copy = ["generated"]
# Folders that must exist before Cargo runs.
create = ["web/dist"]
# Files and folders the programs read that are in no crate they use.
inputs = ["contracts"]
# Variables that change what compiles, and files that may set them.
env = ["API_URL", "MYAPP_*"]
env-files = [".env.local"]
# Where tests put temporary files. Useful when the system's folder is slow.
test-temp = "target/dev/tmp"
# One line of JSON per run, in the main checkout.
timings = ".data/timings.jsonl"

# Variables Cargo gets unless the environment has them.
[set]
SQLX_OFFLINE = "true"
TAURI_CONFIG = { file = "tauri.dev.json" }

# More arguments for rustc, by the name of a crate, with `_` for `-`. Unstable flags work too.
# Only for incremental compiles, and not in CI, where Cargo runs rustc itself.
[rustc]
engine = ["-Zunstable-options", "--jobs-frontend=4"]

# What `prewarm build` makes: once per distinct set of inputs, shared by every checkout.
[programs]
packages = ["app", "server"]
args = ["--no-default-features"]
bins = ["app", "server"]
# A workflow that uploads them, so `build` can download instead of compile.
workflow = ".github/workflows/programs.yml"
```

`prewarm build` warns when the programs read a file that `inputs` misses.
