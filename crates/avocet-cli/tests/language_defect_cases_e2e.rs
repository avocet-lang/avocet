//! The reproductions in `testset/defects` whose defect is fixed. Each case runs in the JIT, in a
//! Debug and an LLVM Release executable and, unless WASM lacks a feature that it uses, in a WASM
//! component. The `.json` next to a case states the result that every backend must give. The
//! programs in `defect_edges` cover the forms that the reproductions leave out. Their tests
//! pass, except those after a comment line with the code of the expected trap (`// E3021`). The
//! modules that a program uses are in the directory of its name.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Expected {
    error_code: Option<String>,
    /// The name of each test, and the code of its trap.
    tests: Vec<(String, Option<String>)>,
}

fn case_path(name: &str, extension: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testset/defects")
        .join(format!("{name}.{extension}"))
}

fn expected(name: &str) -> Expected {
    let text = fs::read_to_string(case_path(name, "json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let string = |value: &serde_json::Value| value.as_str().map(str::to_string);
    let tests = json["tests"].as_array().unwrap().iter();
    Expected {
        error_code: string(&json["compile"]["error_code"]),
        tests: tests
            .map(|test| (string(&test["name"]).unwrap(), string(&test["error_code"])))
            .collect(),
    }
}

fn run(command: &mut Command) -> (Output, String) {
    let output = command.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    (output, text.replace("\r\n", "\n"))
}

fn avocet(command: &str, flags: &[&str], source: &Path) -> (Output, String) {
    run(Command::new(env!("CARGO_BIN_EXE_avocet"))
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg(command)
        .args(flags)
        .arg(source))
}

/// Every `test` of the case as a function, and a `main` that runs the one whose number it reads.
fn native_program(source: &str, tests: usize) -> String {
    let run_async = source.contains("await ");
    let (prefix, call) = if run_async {
        ("async ", "await ")
    } else {
        ("", "")
    };
    let mut text = String::from("use std.io\n");
    let mut count = 0;
    for line in source.lines() {
        if line.starts_with("test \"") {
            text.push_str(&format!("{prefix}fn defect_case_{count}() {{\n"));
            count += 1;
        } else if line != "use std.io" {
            text.push_str(line);
            text.push('\n');
        }
    }
    assert_eq!(count, tests, "the .json must list every test of the case");
    text.push_str(
        "\nfn chosen_case() -> str {\n    match io.read_line() {\n        Ok(line) => { return \
         (line ?? \"\").trim() }\n        Err(_) => { return \"\" }\n    }\n}\n",
    );
    text.push_str(&format!(
        "\npub {prefix}fn main() {{\n    let chosen = chosen_case()\n"
    ));
    for index in 0..count {
        text.push_str(&format!(
            "    if chosen == \"{index}\" {{ {call}defect_case_{index}() }}\n"
        ));
    }
    text.push_str("    println(\"done\")\n}\n");
    text
}

fn check_program(
    expected: &Expected,
    source: &Path,
    flags: &[&str],
    target: &Path,
    start: impl Fn() -> Command,
) {
    let mut arguments = flags.to_vec();
    arguments.extend(["-o", target.to_str().unwrap()]);
    let (output, text) = avocet("build", &arguments, source);
    if text.contains("LLVM compiler unavailable")
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
    {
        return;
    }
    assert!(output.status.success(), "{flags:?}: {text}");
    for (index, (test, code)) in expected.tests.iter().enumerate() {
        let input = target.with_extension("txt");
        fs::write(&input, format!("{index}\n")).unwrap();
        let (output, text) = run(start().stdin(Stdio::from(fs::File::open(&input).unwrap())));
        match code {
            None => assert!(
                output.status.success() && text.ends_with("done\n"),
                "{flags:?}: {test}: {output:?}"
            ),
            Some(code) => assert!(
                !output.status.success() && text.contains(code.as_str()),
                "{flags:?}: {test}: expected {code}: {output:?}"
            ),
        }
    }
}

fn check_edge(name: &str, wasm: bool) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/defect_edges")
        .join(format!("{name}.avo"));
    let source = fs::read_to_string(&path).unwrap();
    let mut tests = Vec::new();
    let mut code = None;
    for line in source.lines() {
        if let Some(rest) = line.strip_prefix("test \"") {
            tests.push((rest.split('"').next().unwrap().to_string(), code.take()));
        }
        code = line.strip_prefix("// E").map(|code| format!("E{code}"));
    }
    let expected = Expected {
        error_code: None,
        tests,
    };
    check_source(name, &path, &expected, wasm);
}

fn check(name: &str, wasm: bool) {
    check_source(name, &case_path(name, "avo"), &expected(name), wasm);
}

fn check_source(name: &str, path: &Path, expected: &Expected, wasm: bool) {
    if let Some(code) = &expected.error_code {
        for command in ["check", "test"] {
            let (output, text) = avocet(command, &["--offline"], path);
            assert_eq!(output.status.code(), Some(1), "{command}: {text}");
            assert!(
                text.contains(&format!("error[{code}]")),
                "{command}: {text}"
            );
        }
        return;
    }

    let (_, text) = avocet("test", &["--offline"], path);
    for (test, code) in &expected.tests {
        let result = if code.is_none() { "ok" } else { "FAILED" };
        assert!(
            // With other modules, the module's name comes before the test's.
            text.contains(&format!("{test}\" ... {result} (")),
            "{test}: {text}"
        );
        if let Some(code) = code {
            assert!(text.contains(&format!("error[{code}]")), "{test}: {text}");
        }
    }

    let dir = std::env::temp_dir().join(format!("avocet_defect_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.avo");
    let program = native_program(&fs::read_to_string(path).unwrap(), expected.tests.len());
    fs::write(&source, program).unwrap();
    let modules = path.with_extension("");
    if modules.is_dir() {
        fs::create_dir(dir.join(name)).unwrap();
        for module in fs::read_dir(&modules).unwrap() {
            let module = module.unwrap();
            fs::copy(module.path(), dir.join(name).join(module.file_name())).unwrap();
        }
    }
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let target = dir.join(format!("{profile}{}", std::env::consts::EXE_SUFFIX));
        check_program(expected, &source, flags, &target, || Command::new(&target));
    }
    if cfg!(feature = "mlir") && wasm {
        let available = Command::new("wasmtime")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        assert!(
            available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
            "Wasmtime CLI is required"
        );
        if available {
            let target = dir.join("case.wasm");
            let flags = ["--target=wasm32-wasip2"];
            check_program(expected, &source, &flags, &target, || {
                let mut command = Command::new("wasmtime");
                command
                    .args(["run", "-C", "cache=n"])
                    .arg(target.with_extension("component.wasm"));
                command
            });
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// One test per case. `native` cases use a feature that WASM does not support.
macro_rules! cases {
    ($($name:ident $(: $native:ident)?),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                let native_only: &[&str] = &[$(stringify!($native))?];
                check(stringify!($name), native_only.is_empty());
            }
        )*
    };
}

macro_rules! edges {
    ($($name:ident $(: $native:ident)?),* $(,)?) => {
        mod edges {
            $(
                #[test]
                fn $name() {
                    let native_only: &[&str] = &[$(stringify!($native))?];
                    super::check_edge(stringify!($name), native_only.is_empty());
                }
            )*
        }
    };
}

edges! {
    adapter_function_values,
    associated_async_function: native,
    associated_functions,
    async_block_returns: native,
    bitwise_widths,
    clones,
    closure_returns,
    compound_assignment_places,
    const_optionals,
    const_order,
    display_bounds,
    duration_ranges,
    duration_units,
    float_to_integer,
    generic_recursion,
    generic_traits,
    impl_bounds,
    integer_text: native,
    invariant_conditions,
    invariant_modules,
    json_tuple_widths: native,
    kernel_generics: native,
    kernel_loops: native,
    list_search,
    mut_closure_copies,
    mut_closures,
    mut_closures_native: native,
    mut_function_values,
    nested_optionals,
    open_payload_equality,
    optional_insertions,
    optional_slots,
    predicate_receivers,
    receiver_snapshots: native,
    result_payload_wrapping,
    scope_parameters: native,
    sort_by_function_value: native,
    sorted_widths: native,
    std_function_values,
    task_captures: native,
    trait_contracts,
    trait_overlap,
    trait_std_targets: native,
    trait_targets,
    type_bounds,
    unit_returns,
    variant_instances,
}

cases! {
    associated_function_call,
    async_block_return_type: native,
    bitwise_literal_expected_type,
    builtin_type_trait_impl,
    clone_method,
    closure_mut_parameter,
    comparison_parsed_as_generic_call,
    const_cycle,
    const_forward_reference,
    const_optional,
    contains_structural_equality,
    contract_bitwise,
    contract_coalesce,
    contract_list_index,
    deep_block_nesting,
    display_generic_bound,
    double_optional_type,
    duplicate_impl_method,
    duration_arithmetic_overflow,
    duration_direct_output,
    duration_unit_overflow,
    float_to_i64_range,
    function_type_argument,
    function_value_mut_parameter,
    generic_record_reuse,
    generic_trait_impl,
    immutable_list_mutation,
    impl_type_parameter_bound,
    invariant_conditions,
    json_tuple_integer_width: native,
    kernel_function_body: native,
    kernel_generic_function: native,
    list_update_between_scopes: native,
    main_signature,
    map_literal_first_key,
    mut_handle_argument,
    nested_optional_wrapping,
    nested_tuple_index,
    ok_none_equality,
    old_outside_ensures,
    optional_element_insertion,
    optional_slot_expected_type,
    pattern_literal_range,
    polymorphic_recursion,
    predicate_source_mutation,
    result_optional_payload,
    scope_handle_function_type,
    scope_parameter_spawn: native,
    shift_precedence,
    sorted_element_types: native,
    std_function_value,
    std_io_print,
    string_compound_assignment,
    struct_literal_in_condition_call,
    task_optional_captures: native,
    trait_impl_mut_mismatch,
    trait_method_contract,
    trait_method_name_overlap,
    type_argument_count,
    type_parameter_bounds,
    u64_literal_conversion,
    u64_to_str: native,
    unit_return_value,
    unit_variant_type_argument,
    variant_constructor_adapter,
}
