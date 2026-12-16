//! ctxpack: pack a folder of code into one prompt-ready file for an LLM.
//!
//! It walks the folders you name, leaves out what .gitignore leaves out,
//! skips binary and oversized files, and prints the rest as one document
//! with every file under its path. No dependencies.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

const USAGE: &str = "usage: ctxpack [PATH]... [--ext rs,py] [--exclude GLOB]... [--format md|xml]
               [--max-file-bytes N] [--hidden] [--no-gitignore] [--list] [-o FILE]";

/// One line of a .gitignore file, or one --exclude pattern.
#[derive(Debug)]
struct Rule {
    /// The folder the rule applies under, ending in '/' unless it is the top.
    base: String,
    pattern: String,
    negate: bool,
    dir_only: bool,
    /// Tied to the folder of its .gitignore, as opposed to matching a name at any depth.
    anchored: bool,
}

impl Rule {
    fn parse(line: &str, base: &str) -> Option<Rule> {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (negate, line) = match line.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let (dir_only, line) = match line.strip_suffix('/') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let anchored = line.contains('/');
        let pattern = line.strip_prefix('/').unwrap_or(line);
        if pattern.is_empty() {
            return None;
        }
        Some(Rule {
            base: base.to_string(),
            pattern: pattern.to_string(),
            negate,
            dir_only,
            anchored,
        })
    }

    fn matches(&self, path: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        let Some(inside) = path.strip_prefix(self.base.as_str()) else {
            return false;
        };
        let subject = if self.anchored {
            inside
        } else {
            inside.rsplit('/').next().unwrap_or(inside)
        };
        glob(self.pattern.as_bytes(), subject.as_bytes())
    }
}

/// Shell-style matching: `*` stays inside one path segment, `**` crosses them, `?` is one character.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(b'*') if pattern.starts_with(b"**") => {
            let rest = &pattern[2..];
            if let Some(after_slash) = rest.strip_prefix(b"/") {
                if glob(after_slash, text) {
                    return true;
                }
            }
            (0..=text.len()).any(|i| glob(rest, &text[i..]))
        }
        Some(b'*') => (0..=text.len())
            .take_while(|&i| !text[..i].contains(&b'/'))
            .any(|i| glob(&pattern[1..], &text[i..])),
        Some(b'?') => text.first().is_some_and(|&c| c != b'/') && glob(&pattern[1..], &text[1..]),
        Some(&c) => text.first() == Some(&c) && glob(&pattern[1..], &text[1..]),
    }
}

/// The last rule that matches decides, as in Git.
fn ignored(rules: &[Rule], path: &str, is_dir: bool) -> bool {
    rules
        .iter()
        .rev()
        .find(|rule| rule.matches(path, is_dir))
        .is_some_and(|rule| !rule.negate)
}

struct Options {
    roots: Vec<String>,
    extensions: Vec<String>,
    excludes: Vec<String>,
    xml: bool,
    max_file_bytes: u64,
    hidden: bool,
    gitignore: bool,
    list: bool,
    output: Option<String>,
}

#[derive(Default, Debug, PartialEq)]
struct Stats {
    files: usize,
    chars: usize,
    binary: usize,
    too_large: usize,
    ignored: usize,
}

struct Packer<'a> {
    options: &'a Options,
    rules: Vec<Rule>,
    out: String,
    stats: Stats,
}

/// A code fence longer than any run of backticks inside the file, so the file cannot close it early.
fn fence(content: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in content.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    "`".repeat(longest.max(2) + 1)
}

fn display(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    text.strip_prefix("./").unwrap_or(&text).to_string()
}

impl Packer<'_> {
    fn add_file(&mut self, path: &Path) -> Result<(), String> {
        let name = display(path);
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase());
        if !self.options.extensions.is_empty()
            && !extension.is_some_and(|e| self.options.extensions.contains(&e))
        {
            self.stats.ignored += 1;
            return Ok(());
        }
        let size = fs::metadata(path)
            .map_err(|e| format!("cannot read {name}: {e}"))?
            .len();
        if size > self.options.max_file_bytes {
            self.stats.too_large += 1;
            return Ok(());
        }
        let bytes = fs::read(path).map_err(|e| format!("cannot read {name}: {e}"))?;
        let Some(content) = String::from_utf8(bytes)
            .ok()
            .filter(|text| !text.contains('\0'))
        else {
            self.stats.binary += 1;
            return Ok(());
        };
        self.stats.files += 1;
        self.stats.chars += content.chars().count();
        let body = content.trim_end_matches('\n');
        // Writing to a String cannot fail.
        let _ = if self.options.list {
            writeln!(self.out, "{name}")
        } else if self.options.xml {
            writeln!(self.out, "<file path=\"{name}\">\n{body}\n</file>\n")
        } else {
            let marks = fence(body);
            let language = path
                .extension()
                .map(|e| e.to_string_lossy())
                .unwrap_or_default();
            writeln!(
                self.out,
                "## {name}\n\n{marks}{language}\n{body}\n{marks}\n"
            )
        };
        Ok(())
    }

    fn walk(&mut self, dir: &Path) -> Result<(), String> {
        let shown = display(dir);
        let base = if shown == "." {
            String::new()
        } else {
            format!("{shown}/")
        };
        let rules_before = self.rules.len();
        if self.options.gitignore {
            if let Ok(text) = fs::read_to_string(dir.join(".gitignore")) {
                self.rules
                    .extend(text.lines().filter_map(|line| Rule::parse(line, &base)));
            }
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(|e| format!("cannot read {shown}: {e}"))?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for path in entries {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            // Symbolic links are left alone: following them can loop or leave the folder.
            let Ok(kind) = fs::symlink_metadata(&path).map(|m| m.file_type()) else {
                continue;
            };
            if kind.is_symlink() || name == ".git" {
                continue;
            }
            let rel = display(&path);
            if (name.starts_with('.') && !self.options.hidden)
                || ignored(&self.rules, &rel, kind.is_dir())
            {
                self.stats.ignored += 1;
            } else if kind.is_dir() {
                self.walk(&path)?;
            } else {
                self.add_file(&path)?;
            }
        }
        self.rules.truncate(rules_before);
        Ok(())
    }
}

fn pack(options: &Options) -> Result<(String, Stats), String> {
    let rules = options
        .excludes
        .iter()
        .filter_map(|pattern| Rule::parse(pattern, ""))
        .collect();
    let mut packer = Packer {
        options,
        rules,
        out: String::new(),
        stats: Stats::default(),
    };
    for root in &options.roots {
        let path = Path::new(root);
        if path.is_dir() {
            packer.walk(path)?;
        } else if path.is_file() {
            packer.add_file(path)?;
        } else {
            return Err(format!("{root} does not exist"));
        }
    }
    Ok((packer.out, packer.stats))
}

fn summary(stats: &Stats) -> String {
    let mut line = format!(
        "{} files, {} characters, about {} tokens",
        stats.files,
        stats.chars,
        stats.chars.div_ceil(4)
    );
    for (count, what) in [
        (stats.binary, "binary"),
        (stats.too_large, "too large"),
        (stats.ignored, "ignored"),
    ] {
        if count > 0 {
            let _ = write!(line, "; {count} {what}");
        }
    }
    line
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        roots: Vec::new(),
        extensions: Vec::new(),
        excludes: Vec::new(),
        xml: false,
        max_file_bytes: 200_000,
        hidden: false,
        gitignore: true,
        list: false,
        output: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--ext" => options.extensions.extend(
                value()?
                    .split(',')
                    .map(|e| e.trim().trim_start_matches('.').to_lowercase())
                    .filter(|e| !e.is_empty()),
            ),
            "--exclude" => options.excludes.push(value()?),
            "--format" => {
                options.xml = match value()?.as_str() {
                    "xml" => true,
                    "md" => false,
                    other => return Err(format!("unknown format {other}; use md or xml")),
                }
            }
            "--max-file-bytes" => {
                options.max_file_bytes = value()?
                    .parse()
                    .map_err(|_| "--max-file-bytes needs a whole number".to_string())?
            }
            "-o" | "--output" => options.output = Some(value()?),
            "--hidden" => options.hidden = true,
            "--no-gitignore" => options.gitignore = false,
            "--list" => options.list = true,
            "--help" | "-h" => return Err(USAGE.to_string()),
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}\n{USAGE}")),
            path => options.roots.push(path.to_string()),
        }
    }
    if options.roots.is_empty() {
        options.roots.push(".".to_string());
    }
    Ok(options)
}

fn run(args: &[String]) -> Result<(), String> {
    let options = parse_args(args)?;
    let (text, stats) = pack(&options)?;
    if stats.files == 0 {
        return Err(format!("nothing to pack ({})", summary(&stats)));
    }
    match &options.output {
        Some(file) => fs::write(file, &text).map_err(|e| format!("cannot write {file}: {e}"))?,
        None => print!("{text}"),
    }
    eprintln!("{}", summary(&stats));
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ctxpack: {message}");
            ExitCode::from(
                if message.contains(USAGE) || message.starts_with("unknown") {
                    2
                } else {
                    1
                },
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(lines: &[&str]) -> Vec<Rule> {
        lines
            .iter()
            .filter_map(|line| Rule::parse(line, ""))
            .collect()
    }

    fn options(root: &Path, extra: &[&str]) -> Options {
        let mut args = vec![root.to_string_lossy().to_string()];
        args.extend(extra.iter().map(|s| s.to_string()));
        parse_args(&args).unwrap()
    }

    /// A throwaway project folder, removed when the test ends.
    struct Project(PathBuf);

    impl Project {
        fn new(name: &str, files: &[(&str, &[u8])]) -> Project {
            let root = env::temp_dir().join(format!("ctxpack-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for (path, content) in files {
                let full = root.join(path);
                fs::create_dir_all(full.parent().unwrap()).unwrap();
                fs::write(full, content).unwrap();
            }
            Project(root)
        }

        fn listed(&self, extra: &[&str]) -> (Vec<String>, Stats) {
            let mut all = vec!["--list"];
            all.extend(extra);
            let (text, stats) = pack(&options(&self.0, &all)).unwrap();
            let prefix = format!("{}/", display(&self.0));
            (
                text.lines()
                    .map(|l| l.strip_prefix(&prefix).unwrap_or(l).to_string())
                    .collect(),
                stats,
            )
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn glob_follows_shell_rules() {
        for (pattern, text, expected) in [
            ("*.log", "debug.log", true),
            ("*.log", "logs/debug.log", false),
            ("**/*.log", "logs/deep/debug.log", true),
            ("**/*.log", "debug.log", true),
            ("src/**", "src/a/b.rs", true),
            ("docs/*.md", "docs/guide.md", true),
            ("docs/*.md", "docs/api/guide.md", false),
            ("file?.txt", "file1.txt", true),
            ("file?.txt", "file12.txt", false),
            ("a/**/z", "a/z", true),
            ("a/**/z", "a/b/c/z", true),
            ("exact", "exactly", false),
        ] {
            assert_eq!(
                glob(pattern.as_bytes(), text.as_bytes()),
                expected,
                "{pattern} vs {text}"
            );
        }
    }

    #[test]
    fn gitignore_rules_match_like_git() {
        let set = rules(&[
            "# comment",
            "",
            "*.log",
            "build/",
            "/TODO.md",
            "docs/*.tmp",
            "!keep.log",
        ]);
        assert!(ignored(&set, "debug.log", false));
        assert!(ignored(&set, "deep/down/debug.log", false));
        assert!(!ignored(&set, "keep.log", false), "a later ! rule wins");
        assert!(ignored(&set, "build", true));
        assert!(
            !ignored(&set, "build", false),
            "a trailing slash means folders only"
        );
        assert!(ignored(&set, "TODO.md", false));
        assert!(
            !ignored(&set, "notes/TODO.md", false),
            "a leading slash ties it to the top"
        );
        assert!(ignored(&set, "docs/a.tmp", false));
        assert!(!ignored(&set, "other/docs/a.tmp", false));
        assert!(!ignored(&set, "src/main.rs", false));
    }

    #[test]
    fn nested_gitignore_applies_only_below_its_folder() {
        let rule = Rule::parse("*.gen.rs", "crates/api/").unwrap();
        assert!(rule.matches("crates/api/src/types.gen.rs", false));
        assert!(!rule.matches("crates/web/src/types.gen.rs", false));
    }

    #[test]
    fn fence_outgrows_backticks_in_the_file() {
        assert_eq!(fence("plain text"), "```");
        assert_eq!(fence("has ``` inside"), "````");
        assert_eq!(fence("has ````` five"), "``````");
    }

    #[test]
    fn packs_a_project_and_skips_what_does_not_belong() {
        let project = Project::new(
            "walk",
            &[
                (".gitignore", b"target/\n*.log\n"),
                ("src/main.rs", b"fn main() {}\n"),
                ("src/lib.rs", b"pub fn add() {}\n"),
                ("README.md", b"# Demo\n"),
                ("debug.log", b"noise"),
                ("target/out.rs", b"generated"),
                ("logo.png", &[0x89, b'P', b'N', b'G', 0, 1, 2]),
                ("latin1.txt", &[b'c', b'a', b'f', 0xe9]),
                (".env", b"SECRET=1"),
                (".git/config", b"[core]"),
                ("docs/.gitignore", b"draft-*\n"),
                ("docs/draft-notes.md", b"wip"),
                ("docs/guide.md", b"Guide\n"),
            ],
        );
        let (files, stats) = project.listed(&[]);
        assert_eq!(
            files,
            ["README.md", "docs/guide.md", "src/lib.rs", "src/main.rs"]
        );
        assert_eq!((stats.files, stats.binary, stats.too_large), (4, 2, 0));
        // .gitignore, .env and docs/.gitignore are hidden; debug.log, target and draft-notes.md are ignored.
        assert_eq!(stats.ignored, 6);

        assert_eq!(
            project.listed(&["--ext", "rs"]).0,
            ["src/lib.rs", "src/main.rs"]
        );
        assert_eq!(
            project.listed(&["--exclude", "src/"]).0,
            ["README.md", "docs/guide.md"]
        );
        assert_eq!(
            project.listed(&["--exclude", "*.md"]).0,
            ["src/lib.rs", "src/main.rs"]
        );
        assert!(project
            .listed(&["--no-gitignore"])
            .0
            .contains(&"target/out.rs".to_string()));
        assert!(project
            .listed(&["--hidden"])
            .0
            .contains(&".env".to_string()));
        assert!(!project
            .listed(&["--hidden"])
            .0
            .iter()
            .any(|f| f.starts_with(".git/")));
        let (small, small_stats) = project.listed(&["--max-file-bytes", "10"]);
        assert_eq!(
            (small, small_stats.too_large),
            (
                vec!["README.md".to_string(), "docs/guide.md".to_string()],
                2
            )
        );
    }

    #[test]
    fn writes_markdown_and_xml() {
        let project = Project::new(
            "format",
            &[
                ("a.py", b"print('hi')\n\n"),
                ("notes.md", b"Use ```code``` here\n"),
            ],
        );
        let root = display(&project.0);
        let (markdown, stats) = pack(&options(&project.0, &[])).unwrap();
        assert_eq!(
            markdown,
            format!("## {root}/a.py\n\n```py\nprint('hi')\n```\n\n## {root}/notes.md\n\n````md\nUse ```code``` here\n````\n\n")
        );
        assert_eq!(stats.chars, 13 + 20);
        let (xml, _) = pack(&options(&project.0, &["--format", "xml", "--ext", ".PY"])).unwrap();
        assert_eq!(
            xml,
            format!("<file path=\"{root}/a.py\">\nprint('hi')\n</file>\n\n")
        );
    }

    #[test]
    fn summary_and_arguments() {
        let stats = Stats {
            files: 3,
            chars: 4001,
            binary: 1,
            too_large: 0,
            ignored: 12,
        };
        assert_eq!(
            summary(&stats),
            "3 files, 4001 characters, about 1001 tokens; 1 binary; 12 ignored"
        );
        assert_eq!(parse_args(&[]).unwrap().roots, ["."]);
        for bad in [
            &["--nope"][..],
            &["--ext"],
            &["--format", "pdf"],
            &["--max-file-bytes", "big"],
        ] {
            let args: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
            assert!(parse_args(&args).is_err(), "{bad:?}");
        }
        assert!(pack(&options(Path::new("/definitely/not/here"), &[])).is_err());
    }
}
