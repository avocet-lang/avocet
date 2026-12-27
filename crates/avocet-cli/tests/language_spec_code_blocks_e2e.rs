//! Compiles every `avocet` code block of the specifications.
//!
//! The words after the language in the fence select the check:
//!
//! - none: a complete module. It has no errors, and its `test` blocks pass.
//! - `error=E1234`: a complete module that reports exactly this error code.
//! - `fragment=name`: partial code. It has no errors with the code that [`fragment`] adds.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ENGLISH: &str = "docs/spec/avocet-spec.md";
const KOREAN: &str = "docs/spec/avocet-spec.ko.md";
const GRAMMAR: &str = "docs/spec/grammar-ebnf.md";

/// The code before and after a partial block.
fn fragment(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "statements" => (
            "pub struct Box<T> { value: T }\n\
             pub enum Status {\n    Active\n    Suspended(str)\n}\n\
             fn fragment(status: Status, items: [i64], start: i64, end: i64, step: i64) {\n\
             let mut n = 3\n",
            "}\n",
        ),
        "collections" => (
            "struct Score { name: str, points: i64 }\n\
             struct Vertex { edges: [Id<Vertex>] }\n\
             fn fragment(scores: [Score], total: i64, ratio: f64, code: i64) {\n",
            "}\n",
        ),
        "read_port" => (
            "",
            "struct Config { port: i64 }\npub enum AppError {\n    Io\n    Parse(str)\n}\n",
        ),
        "sqlite" => (
            "",
            "pub enum DbError {\n    OpenFailed(i32)\n    Unknown\n}\n",
        ),
        _ => return None,
    })
}

struct Block {
    /// The line of the opening fence, counted from 1.
    line: usize,
    /// The words after `avocet`.
    info: String,
    code: String,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn blocks(document: &str) -> Vec<Block> {
    let text = fs::read_to_string(root().join(document)).unwrap();
    let mut lines = text.lines().enumerate();
    let mut found = Vec::new();
    while let Some((index, line)) = lines.next() {
        let Some(info) = line.trim_start().strip_prefix("```") else {
            continue;
        };
        let code: String = lines
            .by_ref()
            .map(|(_, line)| line)
            .take_while(|line| line.trim() != "```")
            .flat_map(|line| [line, "\n"])
            .collect();
        if let Some(info) = info.strip_prefix("avocet") {
            found.push(Block {
                line: index + 1,
                info: info.trim().to_owned(),
                code,
            });
        }
    }
    found
}

fn avocet(command: &str, file: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args([command, "--error-format", "ai-json"])
        .arg(file)
        .arg("-I")
        .arg(root().join("tests/ui/include"))
        .output()
        .unwrap()
}

/// The codes of the errors in AI-JSON output.
fn errors(output: &Output) -> Vec<String> {
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["severity"] == "error")
        .map(|diagnostic| diagnostic["code"].as_str().unwrap().to_owned())
        .collect()
}

/// What is wrong with the block, if anything.
fn problem(block: &Block, file: &Path) -> Option<String> {
    let (before, after, expected) = match block.info.split_once('=') {
        None if block.info.is_empty() => ("", "", None),
        Some(("error", code)) => ("", "", Some(code)),
        Some(("fragment", name)) => match fragment(name) {
            Some((before, after)) => (before, after, None),
            None => return Some(format!("unknown fragment '{name}'")),
        },
        _ => return Some(format!("unknown block kind '{}'", block.info)),
    };
    fs::write(file, format!("{before}{}{after}", block.code)).unwrap();
    let check = avocet("check", file);
    let codes = errors(&check);
    let as_expected = match expected {
        Some(code) => !codes.is_empty() && codes.iter().all(|found| found == code),
        None => check.status.success() && codes.is_empty(),
    };
    if !as_expected {
        return Some(format!(
            "expected {}, found {codes:?}\n{}",
            expected.unwrap_or("no errors"),
            String::from_utf8_lossy(&check.stdout)
        ));
    }
    if expected.is_none() && block.code.lines().any(|line| line.starts_with("test ")) {
        let test = avocet("test", file);
        if !test.status.success() {
            return Some(format!(
                "tests fail\n{}",
                String::from_utf8_lossy(&test.stdout)
            ));
        }
    }
    None
}

fn check_document(document: &str) {
    let name = Path::new(document).file_stem().unwrap().to_str().unwrap();
    let dir = std::env::temp_dir().join(format!("avocet_spec_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let blocks = blocks(document);
    assert!(!blocks.is_empty(), "{document} has no avocet blocks");
    let problems: Vec<String> = blocks
        .iter()
        .filter_map(|block| {
            let file = dir.join(format!("line_{}.avo", block.line));
            problem(block, &file).map(|problem| format!("{document}:{}: {problem}", block.line))
        })
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn english_specification_blocks_compile() {
    check_document(ENGLISH);
}

#[test]
fn korean_specification_blocks_compile() {
    check_document(KOREAN);
}

#[test]
fn grammar_blocks_compile() {
    check_document(GRAMMAR);
}

/// The two languages have the same blocks in the same order; only `//` comments differ.
#[test]
fn english_and_korean_blocks_are_the_same() {
    let normalized = |document| -> Vec<(String, String)> {
        blocks(document)
            .into_iter()
            .map(|block| {
                let code: Vec<&str> = block
                    .code
                    .lines()
                    .map(|line| {
                        let comment = line
                            .match_indices("//")
                            .find(|&(at, _)| line[..at].is_empty() || line[..at].ends_with(' '));
                        comment.map_or(line, |(at, _)| &line[..at]).trim_end()
                    })
                    .collect();
                (block.info, code.join("\n"))
            })
            .collect()
    };
    let (english, korean) = (normalized(ENGLISH), normalized(KOREAN));
    for (english, korean) in english.iter().zip(&korean) {
        assert_eq!(english, korean);
    }
    assert_eq!(english.len(), korean.len());
}
