use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut uppercase = Vec::new();
    let mut lowercase = Vec::new();
    let mut context: Vec<(u32, u32, u32)> = Vec::new();
    let mut ascii_context = [0u8; 128];
    for point in 0..=0x10FFFF {
        let Some(ch) = char::from_u32(point) else {
            continue;
        };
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
            assert!(
                bytes.len() <= 8,
                "uppercase mapping no longer fits the WASM table"
            );
            uppercase.extend_from_slice(&point.to_le_bytes());
            uppercase.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            uppercase.extend_from_slice(bytes);
            uppercase.resize(uppercase.len() + (8 - bytes.len()), 0);
        }
        let mapped: String = ch.to_lowercase().collect();
        if mapped != ch.to_string() {
            let bytes = mapped.as_bytes();
            assert!(
                bytes.len() <= 8,
                "lowercase mapping no longer fits the WASM table"
            );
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
        let kind = if cased {
            1
        } else if transparent {
            2
        } else {
            0
        };
        if point < 128 {
            ascii_context[point as usize] = kind as u8;
        }
        if kind != 0 {
            if let Some((_, end, previous)) = context.last_mut()
                && *end + 1 == point
                && *previous == kind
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
    fs::write(out_dir.join("wasm_pow5.bin"), generate_pow5_table())
        .expect("write WASM Eisel-Lemire power-of-5 table");

    const RUNTIME: &str = "src/wasm_runtime.wat";
    println!("cargo:rerun-if-changed={RUNTIME}");
    let source = fs::read_to_string(RUNTIME).expect("read the WASM runtime");
    let release: String = source
        .lines()
        .filter(|line| !line.ends_with(";;stats"))
        .flat_map(|line| [line, "\n"])
        .collect();
    let mut runtime = assemble_runtime("RUNTIME", &release, None);
    runtime += &assemble_runtime("RUNTIME_STATS", &source, Some(&release));
    fs::write(out_dir.join("wasm_runtime.rs"), runtime).expect("write the WASM runtime");
}

/// Assembles `source` into `static name: &[RuntimeFn]`, in the order of the functions, and
/// `const FN_<NAME>: u32` for each function that `base` does not name already. Without a `base`,
/// `static <name>_TEXTS: &[u8]` holds the static data.
fn assemble_runtime(name: &str, source: &str, base: Option<&str>) -> String {
    use std::fmt::Write;
    use wasmparser::{Name, NameSectionReader, Operator, Parser, Payload, ValType};

    let wasm = wat::parse_str(source).unwrap_or_else(|error| panic!("WASM runtime: {error}"));
    wasmparser::validate(&wasm).unwrap_or_else(|error| panic!("WASM runtime: {error}"));
    let types = |types: &[ValType]| {
        let types: Vec<&str> = types
            .iter()
            .map(|ty| match ty {
                ValType::I32 => "WasmValType::I32",
                ValType::I64 => "WasmValType::I64",
                other => panic!("unexpected type {other} in the WASM runtime"),
            })
            .collect();
        format!("&[{}]", types.join(", "))
    };
    let (mut signatures, mut functions, mut bodies) = (Vec::new(), Vec::new(), Vec::new());
    let (mut names, mut texts) = (Vec::new(), Vec::<u8>::new());
    for payload in Parser::new(0).parse_all(&wasm) {
        match payload.expect("valid WASM runtime") {
            Payload::TypeSection(section) => {
                for ty in section.into_iter_err_on_gc_types() {
                    let ty = ty.expect("function type");
                    signatures.push((types(ty.params()), types(ty.results())));
                }
            }
            Payload::FunctionSection(section) => {
                functions = section.into_iter().map(Result::unwrap).collect();
            }
            Payload::CodeSectionEntry(body) => {
                let range = body.range();
                let bytes = &wasm[range.clone()];
                // The callee of each `call`, whose index the emitter writes.
                let mut calls = Vec::new();
                let mut operators = body.get_operators_reader().expect("operators");
                while !operators.eof() {
                    let (operator, at) = operators.read_with_offset().expect("operator");
                    if let Operator::Call { function_index } = operator {
                        let start = at + 1 - range.start;
                        let end = operators.original_position() - range.start;
                        calls.push((start, end, function_index));
                    }
                }
                bodies.push((bytes.to_vec(), calls));
            }
            Payload::DataSection(section) => {
                texts = section
                    .into_iter()
                    .flat_map(|segment| segment.expect("data segment").data)
                    .copied()
                    .collect();
            }
            Payload::CustomSection(section) if section.name() == "name" => {
                let reader = wasmparser::BinaryReader::new(section.data(), 0);
                for subsection in NameSectionReader::new(reader) {
                    if let Name::Function(map) = subsection.expect("name section") {
                        names = map.into_iter().map(|n| n.unwrap().name).collect();
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = format!("pub(crate) static {name}: &[RuntimeFn] = &[\n");
    for (ty, (body, calls)) in functions.iter().zip(&bodies) {
        let (params, results) = &signatures[*ty as usize];
        writeln!(
            out,
            "RuntimeFn {{ params: {params}, results: {results}, body: &{body:?}, calls: &{calls:?} }},"
        )
        .unwrap();
    }
    out += "];\n";
    if base.is_none() {
        writeln!(out, "pub(crate) static {name}_TEXTS: &[u8] = &{texts:?};").unwrap();
    }
    // The first name is the import.
    for (index, function) in names[1..].iter().enumerate() {
        if base.is_none_or(|base| {
            ![' ', '\n']
                .iter()
                .any(|end| base.contains(&format!("(func ${function}{end}")))
        }) {
            let function = function.to_uppercase();
            writeln!(out, "pub(crate) const FN_{function}: u32 = {index};").unwrap();
        }
    }
    out
}

/// Generates 128-bit normalized approximations of `10^q` for `q in -342..=308`:
/// each 24-byte entry stores `(hi: u64, lo: u64, exp2: i64)` little-endian with
/// bit 63 of `hi` set and `(hi * 2^64 + lo) * 2^(exp2 - 127) ~= 10^q`.
fn generate_pow5_table() -> Vec<u8> {
    fn mul_small(limbs: &mut Vec<u32>, k: u32) {
        let mut carry = 0u64;
        for limb in limbs.iter_mut() {
            let v = u64::from(*limb) * u64::from(k) + carry;
            *limb = v as u32;
            carry = v >> 32;
        }
        if carry != 0 {
            limbs.push(carry as u32);
        }
    }

    fn bit_len(limbs: &[u32]) -> usize {
        for (i, &limb) in limbs.iter().enumerate().rev() {
            if limb != 0 {
                return i * 32 + (32 - limb.leading_zeros() as usize);
            }
        }
        0
    }

    fn pow5(exp: u32) -> Vec<u32> {
        let mut n = vec![1u32];
        for _ in 0..exp {
            mul_small(&mut n, 5);
        }
        n
    }

    fn get_bit(limbs: &[u32], idx: usize) -> u64 {
        let word = idx / 32;
        if word >= limbs.len() {
            return 0;
        }
        u64::from((limbs[word] >> (idx % 32)) & 1)
    }

    /// Computes `floor(2^shift / denom)` where `shift = 127 + bit_len(denom)` so the
    /// quotient strictly fits in `[2^127, 2^128)`.
    fn div_pow2_by_big(shift: usize, denom: &[u32]) -> (u64, u64) {
        fn cmp_big(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
            let alen = a.iter().rposition(|&x| x != 0).map_or(0, |i| i + 1);
            let blen = b.iter().rposition(|&x| x != 0).map_or(0, |i| i + 1);
            alen.cmp(&blen).then_with(|| {
                for i in (0..alen).rev() {
                    let ord = a[i].cmp(&b[i]);
                    if ord != std::cmp::Ordering::Equal {
                        return ord;
                    }
                }
                std::cmp::Ordering::Equal
            })
        }

        fn sub_big(a: &mut Vec<u32>, b: &[u32]) {
            let mut borrow = 0i64;
            for (i, limb) in a.iter_mut().enumerate() {
                let bv = i64::from(*b.get(i).unwrap_or(&0));
                let diff = i64::from(*limb) - bv - borrow;
                if diff < 0 {
                    *limb = (diff + (1i64 << 32)) as u32;
                    borrow = 1;
                } else {
                    *limb = diff as u32;
                    borrow = 0;
                }
            }
            while a.last() == Some(&0) {
                a.pop();
            }
        }

        let mut rem: Vec<u32> = Vec::new();
        let mut hi = 0u64;
        let mut lo = 0u64;
        for bit in (0..=shift).rev() {
            // rem = (rem << 1) | (bit == shift ? 1 : 0)
            let mut carry = if bit == shift { 1u32 } else { 0u32 };
            for limb in rem.iter_mut() {
                let next_carry = *limb >> 31;
                *limb = (*limb << 1) | carry;
                carry = next_carry;
            }
            if carry != 0 {
                rem.push(carry);
            }
            if cmp_big(&rem, denom) != std::cmp::Ordering::Less {
                sub_big(&mut rem, denom);
                if bit >= 64 {
                    hi |= 1u64 << (bit - 64);
                } else {
                    lo |= 1u64 << bit;
                }
            }
        }
        (hi, lo)
    }

    let mut out = Vec::with_capacity(651 * 24);
    for q in -342i32..=308i32 {
        let (hi, lo, exp2) = if q >= 0 {
            let p = pow5(q as u32);
            let bits = bit_len(&p);
            let mut hi = 0u64;
            let mut lo = 0u64;
            for out_bit in 0..128 {
                let src = bits as isize - 128 + out_bit as isize;
                if src >= 0 && get_bit(&p, src as usize) != 0 {
                    if out_bit >= 64 {
                        hi |= 1u64 << (out_bit - 64);
                    } else {
                        lo |= 1u64 << out_bit;
                    }
                }
            }
            let exp2 = (bits as i64 - 1) + i64::from(q);
            (hi, lo, exp2)
        } else {
            let p = pow5((-q) as u32);
            let bits = bit_len(&p);
            let shift = 127 + bits;
            let (mut hi, mut lo) = div_pow2_by_big(shift, &p);
            // Round up by 1 (2^shift is never divisible by 5^|q| for |q| >= 1).
            let (next_lo, carry) = lo.overflowing_add(1);
            lo = next_lo;
            if carry {
                hi = hi.wrapping_add(1);
            }
            let exp2 = -(bits as i64) + i64::from(q);
            (hi, lo, exp2)
        };
        assert!(hi >= (1u64 << 63), "pow5 entry not normalized for q={q}");
        out.extend_from_slice(&hi.to_le_bytes());
        out.extend_from_slice(&lo.to_le_bytes());
        out.extend_from_slice(&exp2.to_le_bytes());
    }
    out
}
