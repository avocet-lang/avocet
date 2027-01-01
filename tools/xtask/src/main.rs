//! Development tasks of the Avocet repository: `cargo xtask std <check|test|verify-bindings>`.
//!
//! The tasks read the files of `stdlib/std` in this checkout and hand them to the compiler
//! libraries directly. The `avocet` command has no such input (RFC-0026).

mod std_library;

use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask std <check|test|verify-bindings>

  check            read stdlib/std as the compiler does and check its contracts
  test             build a compiler with these files in target/xtask-std and run the library tests
  verify-bindings  compare the declarations with the runtime and the code generators";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["std", "check"] => std_library::check(),
        ["std", "test", rest @ ..] => std_library::test(rest),
        ["std", "verify-bindings"] => std_library::verify_bindings(),
        _ => Err(vec![USAGE.to_string()]),
    };
    match result {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(problems) => {
            for problem in &problems {
                eprintln!("error: {problem}");
            }
            ExitCode::FAILURE
        }
    }
}
