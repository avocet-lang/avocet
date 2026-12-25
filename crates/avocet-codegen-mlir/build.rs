use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut uppercase = Vec::new();
    let mut lowercase = Vec::new();
    let mut context: Vec<(u32, u32, u32)> = Vec::new();
    let mut ascii_context = [0u8; 128];
    for point in 0..=0x10FFFF {
        let Some(ch) = char::from_u32(point) else { continue };
        if ch.is_whitespace() {
            if let Some((_, end)) = ranges.last_mut()
                && *end + 1 == point
            {
                *end = point;
            } else {
                ranges.push((point, point));
            }
        }
        let mapped: String = ch.to_uppercase().collect();
        if mapped != ch.to_string() {
            let bytes = mapped.as_bytes();
            assert!(bytes.len() <= 8, "uppercase mapping no longer fits the WASM table");
            uppercase.extend_from_slice(&point.to_le_bytes());
            uppercase.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            uppercase.extend_from_slice(bytes);
            uppercase.resize(uppercase.len() + (8 - bytes.len()), 0);
        }
        let mapped: String = ch.to_lowercase().collect();
        if mapped != ch.to_string() {
            let bytes = mapped.as_bytes();
            assert!(bytes.len() <= 8, "lowercase mapping no longer fits the WASM table");
            lowercase.extend_from_slice(&point.to_le_bytes());
            lowercase.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            lowercase.extend_from_slice(bytes);
            lowercase.resize(lowercase.len() + (8 - bytes.len()), 0);
        }
        // Rust's string lowercase applies Final_Sigma using two Unicode properties that are
        // not stable public char APIs. Query the same runtime behavior to derive the effective
        // categories (cased, ignored, or neither), including characters in both properties.
        let cased = format!("AΣ{ch} ").to_lowercase().starts_with("aσ");
        let transparent = format!("AΣ{ch}A").to_lowercase().starts_with("aσ");
        let kind = if cased { 1 } else if transparent { 2 } else { 0 };
        if point < 128 {
            ascii_context[point as usize] = kind as u8;
        }
        if kind != 0 {
            if let Some((_, end, previous)) = context.last_mut()
                && *end + 1 == point && *previous == kind
            {
                *end = point;
            } else {
                context.push((point, point, kind));
            }
        }
    }
    let output = format!("const WHITE_SPACE_RANGES: &[(i32, i32)] = &{ranges:?};\n");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    fs::write(out_dir.join("wasm_whitespace.rs"), output)
        .expect("write WASM Unicode whitespace ranges");
    fs::write(out_dir.join("wasm_uppercase.bin"), uppercase)
        .expect("write WASM Unicode uppercase mapping");
    fs::write(out_dir.join("wasm_lowercase.bin"), lowercase)
        .expect("write WASM Unicode lowercase mapping");
    let mut context_bytes = Vec::with_capacity(context.len() * 12);
    for (start, end, kind) in context {
        context_bytes.extend_from_slice(&start.to_le_bytes());
        context_bytes.extend_from_slice(&end.to_le_bytes());
        context_bytes.extend_from_slice(&kind.to_le_bytes());
    }
    fs::write(out_dir.join("wasm_case_context.bin"), context_bytes)
        .expect("write WASM Unicode case context table");
    fs::write(out_dir.join("wasm_case_ascii.bin"), ascii_context)
        .expect("write WASM ASCII case context table");
}
