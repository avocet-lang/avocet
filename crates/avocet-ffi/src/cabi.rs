//! C types as [`avocet_abi`] layouts, and the planned C ABI of a projected function (Week 96).
//!
//! Every code generator plans a C call here and lowers the resulting [`CCall`] to its own IR:
//! the calling convention rules live only in `avocet-abi`.

use avocet_abi::{Aggregate, CallPlan, Ext, Field, FieldLayout, Scalar, Target, ValueLayout};
use serde::{Deserialize, Serialize};

use crate::{CFnSig, CStruct, CType};

/// The machine scalar of a C scalar or pointer, with the extension of a narrow integer; `None`
/// for `void`.
pub fn c_scalar(ct: &CType) -> Result<Option<(Scalar, Ext)>, String> {
    let int_ext = |signed: bool| if signed { Ext::Sext } else { Ext::Zext };
    Ok(Some(match ct {
        CType::Void => return Ok(None),
        CType::Bool => (Scalar::I8, Ext::Zext),
        CType::Char {
            signed: Some(false),
        } => (Scalar::I8, Ext::Zext),
        CType::Char { .. } => (Scalar::I8, Ext::Sext),
        CType::Int { bits: 8, signed } => (Scalar::I8, int_ext(*signed)),
        CType::Int { bits: 16, signed } => (Scalar::I16, int_ext(*signed)),
        CType::Int { bits: 32, .. } => (Scalar::I32, Ext::None),
        CType::Int { .. } => (Scalar::I64, Ext::None),
        CType::Float => (Scalar::F32, Ext::None),
        CType::Double => (Scalar::F64, Ext::None),
        CType::Ptr { .. } | CType::Fn(_) => (Scalar::Ptr, Ext::None),
        CType::Unknown(k) if k == "fn_ptr" => (Scalar::Ptr, Ext::None),
        other => {
            return Err(format!(
                "C type '{}' cannot cross the FFI boundary by value yet (pass a pointer)",
                other.to_c_string()
            ));
        }
    }))
}

/// A C struct with its members at their C offsets, and the Avocet record it converts to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CRecord {
    /// The Avocet record name (`c:point.h.Point`); field `i` of the record is member `i`.
    pub name: String,
    pub size: u64,
    pub align: u64,
    pub fields: Vec<(u64, CPart)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CPart {
    Scalar(CType),
    Nested(CRecord),
}

impl CRecord {
    /// The struct `tag` of the `use c` import `module` whose `c_layout` structs are `structs`.
    pub fn build(module: &str, tag: &str, structs: &[CStruct]) -> Result<Self, String> {
        Self::build_at(module, tag, structs, 0)
    }

    fn build_at(
        module: &str,
        tag: &str,
        structs: &[CStruct],
        depth: usize,
    ) -> Result<Self, String> {
        let layout = structs
            .iter()
            .find(|s| s.name == tag)
            .filter(|_| depth <= 16)
            .ok_or_else(|| format!("C struct '{tag}' has no c_layout"))?;
        let fields = layout
            .fields
            .iter()
            .map(|f| {
                Ok((
                    f.offset,
                    match &f.ty {
                        CType::Named(inner) => {
                            CPart::Nested(Self::build_at(module, inner, structs, depth + 1)?)
                        }
                        other => CPart::Scalar(other.clone()),
                    },
                ))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            name: format!("{module}.{}", layout.name),
            size: layout.size,
            align: layout.align,
            fields,
        })
    }

    /// Bytes of a buffer that holds the C copy (see [`Aggregate::buffer_size`]).
    pub fn buffer_size(&self) -> u64 {
        self.size.div_ceil(8) * 8
    }

    /// The layout the calling convention rules classify.
    pub fn aggregate(&self) -> Result<Aggregate, String> {
        let mut fields = Vec::with_capacity(self.fields.len());
        for (offset, part) in &self.fields {
            match part {
                CPart::Nested(inner) => fields.push(Field {
                    offset: *offset,
                    layout: FieldLayout::Aggregate(inner.aggregate()?),
                }),
                CPart::Scalar(ct) => {
                    let (scalar, _) = c_scalar(ct)
                        .map_err(|e| format!("C struct '{}': {e}", self.name))?
                        .ok_or("a 'void' struct member")?;
                    fields.push(Field {
                        offset: *offset,
                        layout: FieldLayout::Scalar(scalar),
                    });
                }
            }
        }
        Ok(Aggregate {
            size: self.size,
            align: self.align,
            fields,
        })
    }
}

/// The planned C ABI of one C function: the [`CallPlan`] with the C struct of every by-value
/// struct parameter and result, which code generators copy to and from Avocet records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CCall {
    pub plan: CallPlan,
    /// The C struct of parameter `i`, or `None` for a scalar.
    pub params: Vec<Option<CRecord>>,
    pub ret: Option<CRecord>,
}

/// Plans the call of `sig`, a function of the `use c` import `module` whose `c_layout` structs
/// are `structs`, for `target` (`None` when the target has no supported C ABI: only scalars).
pub fn plan_c_call(
    target: Option<Target>,
    module: &str,
    sig: &CFnSig,
    structs: &[CStruct],
) -> Result<CCall, String> {
    let layout = |ct: &CType| -> Result<(Option<ValueLayout>, Option<CRecord>), String> {
        Ok(match ct {
            CType::Named(tag) => {
                let record = CRecord::build(module, tag, structs)?;
                (
                    Some(ValueLayout::Aggregate(record.aggregate()?)),
                    Some(record),
                )
            }
            other => (
                c_scalar(other)?.map(|(s, e)| ValueLayout::Scalar(s, e)),
                None,
            ),
        })
    };
    let (ret_layout, ret) = layout(&sig.ret)?;
    let mut params = Vec::with_capacity(sig.params.len());
    let mut records = Vec::with_capacity(sig.params.len());
    for p in &sig.params {
        let (l, record) = layout(&p.ty)?;
        params.push(l.ok_or("'void' parameter")?);
        records.push(record);
    }
    let plan =
        avocet_abi::classify(target, &params, ret_layout.as_ref()).map_err(|e| match e.param {
            Some(i) => format!(
                "C struct '{}' cannot be passed by value on this target",
                records[i].as_ref().map_or("?", |r| r.name.as_str())
            ),
            None => format!(
                "C struct '{}' cannot be returned by value on this target",
                ret.as_ref().map_or("?", |r| r.name.as_str())
            ),
        })?;
    Ok(CCall {
        plan,
        params: records,
        ret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CField, CParam};
    use avocet_abi::{ArgClass, RetClass};

    fn i32_ty() -> CType {
        CType::Int {
            bits: 32,
            signed: true,
        }
    }

    #[test]
    fn nested_structs_plan_with_their_records_and_c_offsets() {
        let vec2 = CStruct {
            name: "Vec2".into(),
            fields: vec![
                CField {
                    name: "x".into(),
                    ty: CType::Float,
                    offset: 0,
                },
                CField {
                    name: "y".into(),
                    ty: CType::Float,
                    offset: 4,
                },
            ],
            size: 8,
            align: 4,
        };
        let rect = CStruct {
            name: "Rect".into(),
            fields: vec![
                CField {
                    name: "min".into(),
                    ty: CType::Named("Vec2".into()),
                    offset: 0,
                },
                CField {
                    name: "max".into(),
                    ty: CType::Named("Vec2".into()),
                    offset: 8,
                },
            ],
            size: 16,
            align: 4,
        };
        let sig = CFnSig {
            name: "area".into(),
            params: vec![
                CParam {
                    name: None,
                    ty: CType::Named("Rect".into()),
                },
                CParam {
                    name: None,
                    ty: i32_ty(),
                },
            ],
            ret: CType::Named("Vec2".into()),
            variadic: false,
        };
        let structs = [vec2, rect];
        let call = plan_c_call(Some(Target::Aapcs64), "c:r.h", &sig, &structs).unwrap();
        let record = call.params[0].as_ref().unwrap();
        assert_eq!(record.name, "c:r.h.Rect");
        assert!(matches!(&record.fields[1], (8, CPart::Nested(v)) if v.name == "c:r.h.Vec2"));
        assert!(
            matches!(&call.plan.params[0], ArgClass::Expand { pieces, .. } if pieces.len() == 4)
        );
        assert_eq!(
            call.plan.params[1],
            ArgClass::Direct(Scalar::I32, Ext::None)
        );
        assert!(matches!(call.plan.ret, RetClass::Expand(_)));
        let err = plan_c_call(None, "c:r.h", &sig, &structs).unwrap_err();
        assert!(err.contains("'c:r.h.Vec2' cannot be returned"), "{err}");
    }
}
