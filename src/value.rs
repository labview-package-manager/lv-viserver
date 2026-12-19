//! [`LvValue`], a front-panel value as it crosses the wire.

use crate::flatten::*;
use crate::path::encode_pth0;
use anyhow::{Result, bail, ensure};
use std::path::Path;

/// A front-panel value lvpm can carry across VI Server.
///
/// The four constructible variants cover what our hook VIs use. `Other` only
/// comes out of decoding: it preserves the raw flattened bytes of a type we
/// recognise well enough to skip but do not interpret.
#[derive(Debug, Clone, PartialEq)]
pub enum LvValue {
    Bool(bool),
    I32(i32),
    Dbl(f64),
    Str(String),
    /// A path, rendered with the platform's separator. LabVIEW flattens these
    /// as `PTH0` records, not as strings.
    Path(String),
    /// A variant carrying its own value and named attributes.
    /// The inner value is usually unremarkable; the attributes are the point.
    Variant {
        value: Box<LvValue>,
        attrs: Vec<(String, LvValue)>,
    },
    /// An array. `elem` is the element's type code, kept separately so an
    /// empty array still knows what it is; `shape` is one length per
    /// dimension and `items` holds the elements in row-major order.
    Array {
        elem: u16,
        shape: Vec<u32>,
        items: Vec<LvValue>,
    },
    Other {
        code: u16,
        data: Vec<u8>,
    },
}

impl LvValue {
    /// The type descriptor code this value flattens under.
    pub fn type_code(&self) -> Result<u16> {
        Ok(match self {
            LvValue::Bool(_) => TD_BOOL,
            LvValue::I32(_) => TD_I32,
            LvValue::Dbl(_) => TD_DBL,
            LvValue::Str(_) => TD_STRING,
            LvValue::Path(_) => TD_PATH,
            LvValue::Variant { .. } => TD_VARIANT,
            LvValue::Array { .. } => TD_ARRAY,
            LvValue::Other { code, .. } => {
                bail!("cannot encode an undecoded value (type {code:#04x})")
            }
        })
    }

    /// Build a one-dimensional array from values that must all share a type.
    pub fn array(items: Vec<LvValue>) -> Result<LvValue> {
        let shape = vec![items.len() as u32];
        LvValue::array_nd(shape, items)
    }

    /// Build an array of `shape.len()` dimensions from row-major `items`.
    pub fn array_nd(shape: Vec<u32>, items: Vec<LvValue>) -> Result<LvValue> {
        ensure!(!shape.is_empty(), "an array needs at least one dimension");
        let want: u64 = shape.iter().map(|d| *d as u64).product();
        ensure!(
            want == items.len() as u64,
            "shape {shape:?} needs {want} elements, got {}",
            items.len()
        );
        let elem = match items.first() {
            Some(first) => first.type_code()?,
            None => bail!("an empty array has no element type; build it with LvValue::empty_array"),
        };
        for v in &items {
            ensure!(v.type_code()? == elem, "array elements have mixed types");
        }
        ensure!(
            elem != TD_ARRAY,
            "arrays of arrays are unsupported (use a shape instead)"
        );
        Ok(LvValue::Array { elem, shape, items })
    }

    /// An empty one-dimensional array of the given element type code.
    pub fn empty_array(elem: u16) -> LvValue {
        LvValue::Array {
            elem,
            shape: vec![0],
            items: Vec::new(),
        }
    }

    /// The value's flattened bytes, without any container padding.
    pub(crate) fn flattened(&self) -> Result<Vec<u8>> {
        Ok(match self {
            LvValue::Bool(b) => vec![*b as u8],
            LvValue::I32(i) => i.to_be_bytes().to_vec(),
            LvValue::Dbl(d) => d.to_be_bytes().to_vec(),
            LvValue::Str(s) => lv_string(s.as_bytes()),
            LvValue::Path(p) => encode_pth0(Path::new(p))?,
            // A variant's flattened form is a complete flattened variant of
            // its own — version header, descriptor table and all.
            LvValue::Variant { .. } => variant(self)?,
            // Arrays flatten as one `u32` length per dimension, then the
            // elements row-major. No padding between them, and strings keep
            // their own length prefix.
            LvValue::Array { elem, shape, items } => {
                let mut out = Vec::with_capacity(4 * shape.len() + 8 * items.len());
                for d in shape {
                    out.extend_from_slice(&d.to_be_bytes());
                }
                for v in items {
                    ensure!(
                        v.type_code()? == *elem,
                        "array element does not match the array's type {elem:#04x}"
                    );
                    out.extend_from_slice(&v.flattened()?);
                }
                out
            }
            LvValue::Other { code, .. } => {
                bail!("cannot encode an undecoded value (type {code:#04x})")
            }
        })
    }
}

impl std::fmt::Display for LvValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LvValue::Bool(b) => write!(f, "{b}"),
            LvValue::I32(i) => write!(f, "{i}"),
            LvValue::Dbl(d) => write!(f, "{d}"),
            LvValue::Str(s) => write!(f, "{s:?}"),
            LvValue::Path(p) => write!(f, "{p}"),
            LvValue::Variant { value, attrs } => {
                write!(f, "variant({value}")?;
                for (k, v) in attrs {
                    write!(f, ", {k}={v}")?;
                }
                write!(f, ")")
            }
            LvValue::Array { shape, items, .. } => fmt_rows(f, shape, items),
            LvValue::Other { code, data } => {
                write!(f, "<type {code:#04x}:")?;
                for b in data {
                    write!(f, " {b:02x}")?;
                }
                write!(f, ">")
            }
        }
    }
}

/// Print row-major `items` with one bracket level per dimension.
pub(crate) fn fmt_rows(
    f: &mut std::fmt::Formatter<'_>,
    shape: &[u32],
    items: &[LvValue],
) -> std::fmt::Result {
    write!(f, "[")?;
    match shape {
        // Innermost dimension (or a shape we cannot trust): print the values.
        [] | [_] => {
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                write!(f, "{v}")?;
            }
        }
        [outer, rest @ ..] => {
            let stride = items.len() / (*outer).max(1) as usize;
            for (i, row) in items
                .chunks(stride.max(1))
                .take(*outer as usize)
                .enumerate()
            {
                if i > 0 {
                    write!(f, ", ")?;
                }
                fmt_rows(f, rest, row)?;
            }
        }
    }
    write!(f, "]")
}
