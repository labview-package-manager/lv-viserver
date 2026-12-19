//! LabVIEW's flattened data: type codes, type descriptors, variants and
//! method parameter blocks, and the `Reader` that decodes replies.

use crate::path::decode_pth0;
use crate::value::*;
use anyhow::{Context, Result, bail, ensure};

// ---------------------------------------------------------------------------
// Values and their flattened encoding
// ---------------------------------------------------------------------------

/// LabVIEW type codes as they appear in the low byte of a type descriptor's
/// code word (the high byte carries flags; 0x40 = "has a name"). They match
/// `LvTypeCode` in the Rust-LabVIEW-Interop crate.
pub(crate) const TD_I32: u16 = 0x03;
pub(crate) const TD_DBL: u16 = 0x0a;
pub(crate) const TD_BOOL: u16 = 0x21;
pub(crate) const TD_STRING: u16 = 0x30;
pub(crate) const TD_ARRAY: u16 = 0x40;
pub const TD_PATH: u16 = 0x32;
pub(crate) const TD_VARIANT: u16 = 0x53;
pub(crate) const TD_ENUM_U8: u16 = 0x15;
pub(crate) const TD_ENUM_U16: u16 = 0x16;
pub(crate) const TD_ENUM_U32: u16 = 0x17;

/// Flattened size of an enum's value: its integer's.
pub(crate) fn enum_size(code: u16) -> Option<usize> {
    match code {
        TD_ENUM_U8 => Some(1),
        TD_ENUM_U16 => Some(2),
        TD_ENUM_U32 => Some(4),
        _ => None,
    }
}

/// Flattened sizes of the fixed-size numeric family (codes 0x01..=0x0b:
/// i8..i64, u8..u64, sgl, dbl, ext), used to skip values we do not decode.
pub(crate) fn numeric_size(code: u16) -> Option<usize> {
    match code {
        0x01 | 0x05 => Some(1),
        0x02 | 0x06 => Some(2),
        0x03 | 0x07 | 0x09 => Some(4),
        0x04 | 0x08 | 0x0a => Some(8),
        0x0b => Some(16),
        _ => None,
    }
}

/// A LabVIEW string: `u32 length | bytes`, no padding of its own.
pub(crate) fn lv_string(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

/// A Pascal string padded to even length, as used for names inside type
/// descriptors.
pub(crate) fn pascal_padded(name: &str) -> Result<Vec<u8>> {
    let bytes = name.as_bytes();
    ensure!(bytes.len() <= 255, "name too long: {name:?}");
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(bytes.len() as u8);
    out.extend_from_slice(bytes);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    Ok(out)
}

/// Build a flattened type descriptor.
///
/// Every length in the observed captures follows one rule set:
///
/// ```text
/// u16 len          total descriptor length, itself included
/// u16 flags|code   0x40 flag = named; code in the low byte
/// [ff ff ff ff]    strings and paths only
/// [00]             fixed-size numerics only (one reserved byte)
/// [pascal name]    padded to even length, when named
/// ```
pub(crate) fn type_desc(code: u16, name: Option<&str>) -> Result<Vec<u8>> {
    let flags: u16 = if name.is_some() { 0x40 } else { 0x00 };
    let mut td = vec![0, 0];
    td.extend_from_slice(&((flags << 8) | code).to_be_bytes());
    if code == TD_STRING || code == TD_PATH {
        td.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    }
    if numeric_size(code).is_some() {
        td.push(0);
    }
    if let Some(n) = name {
        td.extend_from_slice(&pascal_padded(n)?);
    }
    let len = td.len() as u16;
    td[0..2].copy_from_slice(&len.to_be_bytes());
    Ok(td)
}

/// Build a flattened array type descriptor. It carries no element type of its
/// own — it points at another entry of the same descriptor table by index:
///
/// ```text
/// u16 len          total descriptor length, itself included
/// u16 flags|0x40   0x40 flag = named
/// u16 dims         dimension count
/// u32 * dims       each dimension's size; ff ff ff ff = variable
/// u16 elem         index of the element's descriptor in the table
/// [pascal name]    padded to even length, when named
/// ```
///
/// Nothing in it depends on the element type, so a DBL, I32 or Boolean array
/// differs from a String array only in the descriptor it points at.
pub(crate) fn array_desc(elem: u16, dims: u16, name: Option<&str>) -> Result<Vec<u8>> {
    ensure!(
        dims >= 1,
        "an array descriptor needs at least one dimension"
    );
    let flags: u16 = if name.is_some() { 0x40 } else { 0x00 };
    let mut td = vec![0, 0];
    td.extend_from_slice(&((flags << 8) | TD_ARRAY).to_be_bytes());
    td.extend_from_slice(&dims.to_be_bytes());
    for _ in 0..dims {
        td.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]); // each of variable size
    }
    td.extend_from_slice(&elem.to_be_bytes());
    if let Some(n) = name {
        td.extend_from_slice(&pascal_padded(n)?);
    }
    let len = td.len() as u16;
    td[0..2].copy_from_slice(&len.to_be_bytes());
    Ok(td)
}

/// The flattening version stamped on variants we produce: LabVIEW 2020
/// release, in LabVIEW's own major/minor/fix/stage encoding.
///
/// **The tolerance only runs one way.** A server unflattens data stamped at or
/// below its own version and rejects anything above it with error 122, "the
/// resource you are attempting to open was created in a more recent version of
/// LabVIEW". This stamp was 2026, which made every `Ctrl Val.Set` fail on a
/// 2025 server — and since relinking a folder begins by setting the folder
/// control, every package failed to relink there while 2026 worked.
///
/// Note this is the opposite of the *handshake* stamp, which a server tolerates
/// in both directions: a 2025 server accepts a client claiming 2026 with
/// `err=0`. Only flattened data is checked against the server's own version.
///
/// 2020 is the oldest LabVIEW lvpm supports and the version the bundled relink
/// VI is saved for, so it is the safe floor for every target.
pub(crate) const FLATTEN_VERSION: u32 = 0x2000_8000;

/// After a type-descriptor table comes a u16 pair selecting the table entry
/// the data conforms to. Single-descriptor containers always carry this value.
pub(crate) const SINGLE_TD: [u8; 4] = [0x00, 0x01, 0x00, 0x00];

/// Build the type-descriptor table a value needs, returning the table and the
/// index of the entry the flattened data itself conforms to.
///
/// A scalar needs one entry; an array needs its element's entry first and then
/// its own, which references that element by index — the same shape LabVIEW's
/// own client sends, unnamed descriptors included.
pub(crate) fn td_table(v: &LvValue) -> Result<(Vec<Vec<u8>>, u16)> {
    match v {
        LvValue::Array { elem, shape, .. } => {
            ensure!(*elem != TD_ARRAY, "arrays of arrays are unsupported");
            let dims = u16::try_from(shape.len()).context("too many array dimensions")?;
            let table = vec![type_desc(*elem, None)?, array_desc(0, dims, None)?];
            Ok((table, 1))
        }
        other => Ok((vec![type_desc(other.type_code()?, None)?], 0)),
    }
}

/// Flatten a value into a LabVIEW variant:
///
/// ```text
/// u32 version | u32 descriptor count | type descriptors... |
/// 00 01 | u16 root | flattened value | u32 attribute count (0)
/// ```
///
/// The `00 01` is the number of top-level types (always one); `root` selects
/// which table entry the data conforms to — 0 for a scalar, the array's own
/// index for an array. [`SINGLE_TD`] is exactly this pair for the scalar case.
///
/// Variants carry no padding of their own; any padding belongs to whatever
/// contains them.
pub(crate) fn variant(v: &LvValue) -> Result<Vec<u8>> {
    // An LvValue::Variant IS a flattened variant: its inner value provides
    // the descriptors and data, its attributes go where a bare value writes
    // the zero count — each as `lv-string name | flattened variant`.
    let (inner, attrs): (&LvValue, &[(String, LvValue)]) = match v {
        LvValue::Variant { value, attrs } => (value, attrs),
        other => (other, &[]),
    };
    let (table, root) = td_table(inner)?;
    let value = inner.flattened()?;
    let mut out = Vec::with_capacity(16 + value.len());
    out.extend_from_slice(&FLATTEN_VERSION.to_be_bytes());
    out.extend_from_slice(&(table.len() as u32).to_be_bytes());
    for td in &table {
        out.extend_from_slice(td);
    }
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&root.to_be_bytes());
    out.extend_from_slice(&value);
    out.extend_from_slice(&(attrs.len() as u32).to_be_bytes());
    for (name, av) in attrs {
        out.extend_from_slice(&lv_string(name.as_bytes()));
        out.extend_from_slice(&variant(av)?);
    }
    Ok(out)
}

/// Build one parameter block of a `VIDoMethod` argument list.
///
/// ```text
/// u32 0x10        block marker
/// u32 blk         everything after this field
/// u32 tdsec       the type-descriptor section: count + descriptor + selector
/// u32 1           descriptor count
/// type descriptor (named — the parameter's name travels here)
/// 00 01 00 00     descriptor selector
/// value           padded to even length
/// ```
pub(crate) fn param(td: Vec<u8>, value: &[u8]) -> Vec<u8> {
    let tdsec = 4 + td.len() + SINGLE_TD.len();
    let padded = value.len() + value.len() % 2;
    let blk = 4 + tdsec + padded;
    let mut out = Vec::with_capacity(12 + blk);
    out.extend_from_slice(&0x10u32.to_be_bytes());
    out.extend_from_slice(&(blk as u32).to_be_bytes());
    out.extend_from_slice(&(tdsec as u32).to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&td);
    out.extend_from_slice(&SINGLE_TD);
    out.extend_from_slice(value);
    if value.len() % 2 == 1 {
        out.push(0);
    }
    out
}

/// Frame a method's parameter blocks:
///
/// ```text
/// u32 slots       parameter count + 1, counting the return slot
/// u32 flags       0x01, plus 0x20 when a return-type section follows
/// u32 length      of the return-type section (0 when absent)
/// [return types]
/// parameters...
/// ```
///
/// A method only returns data if the request declares the type it expects —
/// `Ctrl Val.Get` without a return-type section comes back err=0 and empty.
pub(crate) fn method_args(params: &[Vec<u8>], return_types: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(params.len() as u32 + 1).to_be_bytes());
    out.extend_from_slice(&(1u32 | if return_types.is_some() { 0x20 } else { 0 }).to_be_bytes());
    match return_types {
        Some(t) => {
            out.extend_from_slice(&(t.len() as u32).to_be_bytes());
            out.extend_from_slice(t);
        }
        None => out.extend_from_slice(&0u32.to_be_bytes()),
    }
    for p in params {
        out.extend_from_slice(p);
    }
    out
}

/// An upper bound on a variant's descriptor table, so a corrupt count cannot
/// make us allocate wildly. Real panels stay in the single digits.
pub(crate) const MAX_TYPE_DESCS: u32 = 64;

/// What a flattened type descriptor tells us that decoding the data needs.
/// `dims` and `elem` are meaningful only for arrays.
pub(crate) struct TypeDesc {
    code: u16,
    dims: u16,
    elem: u16,
}

/// A bounds-checked cursor over a reply.
pub(crate) struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(b: &'a [u8]) -> Self {
        Reader { b, pos: 0 }
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(
            self.pos + n <= self.b.len(),
            "reply truncated at byte {}",
            self.pos
        );
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub(crate) fn lv_string(&mut self) -> Result<Vec<u8>> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }

    /// Decode one variant.
    ///
    /// ```text
    /// u32 version | u32 descriptor count | type descriptors... |
    /// 00 01 | u16 root | flattened value | u32 attribute count
    /// ```
    ///
    /// A scalar sends one descriptor and root 0. An array sends its element's
    /// descriptor and its own, and roots the data at the array — so the count
    /// is not a constant and the descriptors have to be kept, not skipped.
    pub(crate) fn variant(&mut self) -> Result<LvValue> {
        let _version = self.u32()?;
        let count = self.u32()?;
        ensure!(count >= 1, "variant with no type descriptors");
        ensure!(
            count <= MAX_TYPE_DESCS,
            "variant with {count} type descriptors is implausible"
        );
        let table: Vec<TypeDesc> = (0..count)
            .map(|_| self.type_desc())
            .collect::<Result<_>>()?;
        let tops = self.u16()?;
        ensure!(
            tops == 1,
            "variant with {tops} top-level types is unsupported"
        );
        let root = self.u16()?;
        let value = self.value(&table, root, 0)?;
        let n = self.u32()?;
        ensure!(
            n <= MAX_TYPE_DESCS,
            "variant with {n} attributes is implausible"
        );
        if n == 0 {
            return Ok(value);
        }
        let mut attrs = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let name = String::from_utf8_lossy(&self.lv_string()?).into_owned();
            let av = self
                .variant()
                .with_context(|| format!("decoding attribute {name:?}"))?;
            attrs.push((name, av));
        }
        Ok(LvValue::Variant {
            value: Box::new(value),
            attrs,
        })
    }

    /// Read one type descriptor, keeping only what decoding the data needs.
    /// Its own length field carries us past the name and any reserved fields.
    pub(crate) fn type_desc(&mut self) -> Result<TypeDesc> {
        let start = self.pos;
        let len = self.u16()? as usize;
        ensure!(len >= 4, "malformed type descriptor (length {len})");
        let code = self.u16()? & 0x00ff; // the high byte is flags, not type
        let (mut dims, mut elem) = (1u16, 0u16);
        if code == TD_ARRAY {
            dims = self.u16()?;
            for _ in 0..dims {
                self.u32()?; // each dimension's size; ff ff ff ff = variable
            }
            elem = self.u16()?;
        }
        let read = self.pos - start;
        ensure!(
            read <= len,
            "type descriptor overruns its length ({read} > {len})"
        );
        self.take(len - read)?; // name and anything else we do not need
        Ok(TypeDesc { code, dims, elem })
    }

    /// Read one flattened `PTH0` record as the path it names.
    pub(crate) fn pth0(&mut self) -> Result<String> {
        let (path, used) = decode_pth0(&self.b[self.pos..])?;
        self.pos += used;
        Ok(path.to_path_string())
    }

    /// Decode the value at table entry `idx`. `depth` bounds the recursion: a
    /// malformed table could otherwise point an array at itself.
    pub(crate) fn value(&mut self, table: &[TypeDesc], idx: u16, depth: u32) -> Result<LvValue> {
        ensure!(depth < 8, "type descriptors nest too deeply");
        let td = table
            .get(idx as usize)
            .with_context(|| format!("type descriptor {idx} is outside the table"))?;
        Ok(match td.code {
            TD_BOOL => LvValue::Bool(self.take(1)?[0] != 0),
            TD_I32 => LvValue::I32(i32::from_be_bytes(self.take(4)?.try_into().unwrap())),
            TD_DBL => LvValue::Dbl(f64::from_be_bytes(self.take(8)?.try_into().unwrap())),
            TD_STRING => LvValue::Str(String::from_utf8_lossy(&self.lv_string()?).into_owned()),
            TD_PATH => LvValue::Path(self.pth0()?),
            // A variant nested in other data is a complete flattened variant.
            TD_VARIANT => self.variant()?,
            TD_ARRAY => {
                // One `u32` length per dimension, then the elements row-major.
                ensure!(td.dims >= 1, "array descriptor claims no dimensions");
                let shape: Vec<u32> = (0..td.dims).map(|_| self.u32()).collect::<Result<_>>()?;
                let n: u64 = shape.iter().map(|d| *d as u64).product();
                // One element is at least one byte, so a count larger than
                // what is left in the reply is corrupt, not merely truncated.
                ensure!(
                    n <= (self.b.len() - self.pos) as u64,
                    "array of {n} elements does not fit in the remaining {} bytes",
                    self.b.len() - self.pos
                );
                let elem = table.get(td.elem as usize).with_context(|| {
                    format!("array element type {} is outside the table", td.elem)
                })?;
                let mut items = Vec::with_capacity(n as usize);
                for i in 0..n {
                    items.push(
                        self.value(table, td.elem, depth + 1)
                            .with_context(|| format!("decoding array element {i}"))?,
                    );
                }
                LvValue::Array {
                    elem: elem.code,
                    shape,
                    items,
                }
            }
            // An enum is its integer; the item names stay in the descriptor.
            code if enum_size(code).is_some() => LvValue::Other {
                code,
                data: self.take(enum_size(code).unwrap())?.to_vec(),
            },
            other => match numeric_size(other) {
                // Recognised size: preserve the bytes so the rest of the
                // reply stays parseable.
                Some(n) => LvValue::Other {
                    code: other,
                    data: self.take(n)?.to_vec(),
                },
                // Unknown size means we cannot find the next element.
                None => bail!("control type {other:#04x} is not supported"),
            },
        })
    }
}
