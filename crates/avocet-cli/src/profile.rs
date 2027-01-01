//! Wall-clock timings of the stages of one `avocet build` or `avocet run`.
//!
//! Stages nest: a stage started inside another is its child. Every command records its
//! stages (a few `Instant` reads); the summary line of a build reads its frontend, code
//! generation and total time from them, and `--verbose` prints the whole tree.

use std::{cell::RefCell, fmt::Write as _, time::Instant};

struct Stage {
    name: String,
    depth: usize,
    ms: f64,
}

struct Profile {
    start: Instant,
    stages: Vec<Stage>,
    depth: usize,
    notes: Vec<String>,
}

thread_local! {
    static PROFILE: RefCell<Profile> = RefCell::new(Profile {
        start: Instant::now(),
        stages: Vec::new(),
        depth: 0,
        notes: Vec::new(),
    });
}

/// Runs `f` as the stage `name`, a child of the stage running now.
pub(crate) fn stage<T>(name: &str, f: impl FnOnce() -> T) -> T {
    let index = PROFILE.with_borrow_mut(|p| {
        p.stages.push(Stage {
            name: name.to_string(),
            depth: p.depth,
            ms: 0.0,
        });
        p.depth += 1;
        p.stages.len() - 1
    });
    let start = Instant::now();
    let out = f();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    PROFILE.with_borrow_mut(|p| {
        p.stages[index].ms = ms;
        p.depth -= 1;
    });
    out
}

/// Records `ms` measured elsewhere (by a backend) as the stage `name`, a child of the stage
/// running now.
pub(crate) fn record(name: &str, ms: f64) {
    PROFILE.with_borrow_mut(|p| {
        let depth = p.depth;
        p.stages.push(Stage {
            name: name.to_string(),
            depth,
            ms,
        });
    });
}

/// Adds a line that `report` prints before the stages. Printing it at once could put it before
/// the AI-JSON report of `run`, which must be the first line of standard error.
pub(crate) fn note(line: String) {
    PROFILE.with_borrow_mut(|p| p.notes.push(line));
}

/// The time of the top-level stages named `name`, summed.
pub(crate) fn top_level_ms(name: &str) -> f64 {
    PROFILE.with_borrow(|p| {
        p.stages
            .iter()
            .filter(|s| s.depth == 0 && s.name == name)
            .map(|s| s.ms)
            .sum()
    })
}

/// Milliseconds since the command started.
pub(crate) fn elapsed_ms() -> f64 {
    PROFILE.with_borrow(|p| p.start.elapsed().as_secs_f64() * 1000.0)
}

/// The notes, then the stage tree: one line per stage with its time and its share of the
/// command's time.
/// Stages of the same name under the same parent (one per module) are summed into one line
/// with their count.
pub(crate) fn report() -> String {
    let total = elapsed_ms();
    PROFILE.with_borrow(|p| {
        // (name, depth, ms, count), merged with earlier siblings of the same name.
        let mut rows: Vec<(String, usize, f64, usize)> = Vec::new();
        let mut parents: Vec<usize> = Vec::new();
        let mut row_parent: Vec<Option<usize>> = Vec::new();
        for stage in &p.stages {
            parents.truncate(stage.depth);
            let parent = parents.last().copied();
            let same = rows
                .iter()
                .enumerate()
                .position(|(i, (name, depth, _, _))| {
                    *depth == stage.depth && *name == stage.name && row_parent[i] == parent
                });
            let index = match same {
                Some(i) => {
                    rows[i].2 += stage.ms;
                    rows[i].3 += 1;
                    i
                }
                None => {
                    rows.push((stage.name.clone(), stage.depth, stage.ms, 1));
                    row_parent.push(parent);
                    rows.len() - 1
                }
            };
            parents.push(index);
        }
        // Children follow their parent in the order they first ran.
        let mut order = Vec::with_capacity(rows.len());
        fn visit(
            parent: Option<usize>,
            rows: &[(String, usize, f64, usize)],
            row_parent: &[Option<usize>],
            order: &mut Vec<usize>,
        ) {
            for i in 0..rows.len() {
                if row_parent[i] == parent {
                    order.push(i);
                    visit(Some(i), rows, row_parent, order);
                }
            }
        }
        visit(None, &rows, &row_parent, &mut order);

        let label = |(name, depth, _, count): &(String, usize, f64, usize)| {
            let indent = "  ".repeat(*depth);
            if *count > 1 {
                format!("{indent}{name} (x{count})")
            } else {
                format!("{indent}{name}")
            }
        };
        let width = order
            .iter()
            .map(|&i| label(&rows[i]).chars().count())
            .max()
            .unwrap_or(0)
            .max("total".len());
        let mut out = String::new();
        for note in &p.notes {
            let _ = writeln!(out, "{note}");
        }
        out.push_str("profile (wall clock):");
        for &i in &order {
            let row = &rows[i];
            let share = if total > 0.0 {
                row.2 / total * 100.0
            } else {
                0.0
            };
            let _ = write!(
                out,
                "\n  {:<width$}  {:>10.2} ms  {:>5.1}%",
                label(row),
                row.2,
                share
            );
        }
        let _ = write!(out, "\n  {:<width$}  {:>10.2} ms", "total", total);
        out
    })
}
