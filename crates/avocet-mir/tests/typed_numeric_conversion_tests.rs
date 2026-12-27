use avocet_diag::SourceFile;

#[test]
fn numeric_conversions_have_explicit_targets_in_cfg() {
    let source = SourceFile::new(
        "numeric_conversion.avo",
        "fn convert(x: i64) -> u8 { u8(x) }\n",
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    let dump = mir.program.functions[0].cfg.dump();
    assert!(dump.contains("numeric_convert<u8>"), "{dump}");
    assert!(
        mir.program.functions[0]
            .cfg
            .blocks
            .iter()
            .flat_map(|block| &block.insts)
            .any(|inst| {
                matches!(
                    inst,
                    avocet_mir::MirInst::Assign {
                        rvalue: avocet_mir::MirRvalue::NumericConvert {
                            target: avocet_hir::Ty::U8,
                            ..
                        },
                        ..
                    }
                )
            }),
        "{dump}"
    );
}
