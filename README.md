# ctxpack

[![CI](https://github.com/zips/ctxpack/actions/workflows/ci.yml/badge.svg)](https://github.com/zips/ctxpack/actions/workflows/ci.yml)

Pack a folder of code into one prompt-ready file for an LLM.

To ask a model about a codebase you have to give it the code. Copying files by hand misses some and drags in build output, lock files and images. ctxpack walks the folder, leaves out what `.gitignore` leaves out, skips binary and oversized files, and prints the rest as one document with every file under its path. It also tells you roughly how many tokens that is. Rust, no dependencies, one small binary.

```console
$ ctxpack src --ext rs -o context.md
14 files, 48213 characters, about 12054 tokens; 2 binary; 31 ignored
```

````markdown
## src/main.rs

```rs
fn main() {
    println!("hello");
}
```

## src/lib.rs
...
````

## Install

```bash
cargo install --git https://github.com/zips/ctxpack
```

## Use

```bash
ctxpack                              # the current folder, to standard output
ctxpack src docs README.md           # several folders and files
ctxpack --ext rs,toml                # only these file types
ctxpack --exclude tests/ --exclude "*.snap"
ctxpack --list                       # just the file names: check before you paste
ctxpack --format xml -o context.xml  # <file path="..."> blocks instead of Markdown
ctxpack | pbcopy                     # straight to the clipboard on macOS
```

| Option | Meaning |
| --- | --- |
| `--ext rs,py` | Keep only files with these extensions |
| `--exclude GLOB` | Leave out matching files or folders. Same syntax as a `.gitignore` line. Repeatable |
| `--format md\|xml` | Markdown code blocks (default) or `<file>` blocks |
| `--max-file-bytes N` | Skip files larger than this. Default 200000 |
| `--hidden` | Include files and folders whose names start with a dot |
| `--no-gitignore` | Do not read `.gitignore` files |
| `--list` | Print the file names that would be packed, and nothing else |
| `-o FILE` | Write to a file |

The summary goes to standard error, so it never ends up in the packed text.

## What it leaves out

- Anything matched by a `.gitignore` in the folders it walks, including nested ones
- `.git`, and other dot files and folders unless you pass `--hidden`
- Files that are not valid UTF-8 text, such as images and compiled output
- Files over the size limit
- Symbolic links

Check the list before sending code to a model. ctxpack does not look inside files for passwords or keys. A secret in a tracked file will be packed like any other text.

## Limits

- The token figure is characters divided by four, a rule of thumb for English and code. Real counts depend on the model.
- `.gitignore` support covers the common syntax: `*`, `**`, `?`, a leading or trailing `/`, and `!` to re-include. Character classes like `[abc]` are not supported, and neither are a global gitignore file or `.git/info/exclude`.
- A `.gitignore` above the folder you name is not read. Run it from the top of the repository.
- The XML format does not escape `<` or `&` inside files. It is meant for models, not XML parsers.

## Develop

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

MIT licensed.
