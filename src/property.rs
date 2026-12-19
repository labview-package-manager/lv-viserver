//! VI properties over `VIAttrVector`: the request, the reply, and
//! [`ExecState`].

use crate::connection::*;
use crate::flatten::*;
use crate::value::*;
use anyhow::{Context, Result, bail, ensure};

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

/// VI property ids. They are the codes LabVIEW stores in its own Property
/// Nodes, and the wire's ids: see the Properties section of
/// `docs/vi-server-protocol.md`.
pub(crate) const PROP_EXEC_STATE: u32 = 557;

/// The word that ends every attribute vector LabVIEW's own client sent.
pub(crate) const ATTR_TRAILER: u32 = 0x0000_0200;

/// An enum descriptor with no item names: `len | code | u16 0 | 00`.
///
/// A property whose type is an enum must be read as one. Declared as a plain
/// U32 (or U16), `Execution:State` and its kin are refused with error 42; an
/// enum descriptor with no items, or with exactly the property's own items, is
/// accepted, and one with other items is refused again. The reserved byte a
/// fixed-size numeric carries after its code comes after an enum's items, the
/// items padded to even before it.
pub(crate) fn enum_desc(code: u16) -> Vec<u8> {
    let mut td = vec![0, 0];
    td.extend_from_slice(&code.to_be_bytes());
    td.extend_from_slice(&0u16.to_be_bytes()); // no items: 6 bytes, even already
    td.push(0); // the reserved byte
    let len = td.len() as u16;
    td[0..2].copy_from_slice(&len.to_be_bytes());
    td
}

/// A `VIAttrVector` request that READS VI properties, as LabVIEW's own client
/// frames it:
///
/// ```text
/// u32 refnum | u32 2 | u32 count
/// per property: u32 1 (read) | u32 id | u32 blk
///               u32 tdsec | u32 1 | descriptor | 00 01 00 00 | [00 to even]
/// u32 00000200
/// ```
///
/// `blk` is everything after it, padded to even; `tdsec` is the count, the
/// descriptor and the selector. A read declares the type it wants back. With
/// `None` the property is sent with `blk` 0, as LabVIEW's client sends an
/// unwired output, and nothing comes back for it.
pub(crate) fn vi_attr_read_body(vi: VIRef, props: &[(u32, Option<Vec<u8>>)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&vi.0.to_be_bytes());
    body.extend_from_slice(&ARGS_FORMAT.to_be_bytes());
    body.extend_from_slice(&(props.len() as u32).to_be_bytes());
    for (id, td) in props {
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&id.to_be_bytes());
        match td {
            None => body.extend_from_slice(&0u32.to_be_bytes()),
            Some(td) => {
                let tdsec = 4 + td.len() + SINGLE_TD.len();
                let blk = 4 + tdsec;
                let padded = blk + blk % 2;
                body.extend_from_slice(&(padded as u32).to_be_bytes());
                body.extend_from_slice(&(tdsec as u32).to_be_bytes());
                body.extend_from_slice(&1u32.to_be_bytes());
                body.extend_from_slice(td);
                body.extend_from_slice(&SINGLE_TD);
                body.resize(body.len() + (padded - blk), 0);
            }
        }
    }
    body.extend_from_slice(&ATTR_TRAILER.to_be_bytes());
    body
}

/// The values of a `VIAttrVector` reply, in the order `ids` were asked for:
/// `None` for one read with no declared type.
///
/// A read reply came back as `u32 count | 0 | 0 | properties`, each property
/// `u32 flag | u32 id | u32 blk | [u32 tdsec | u32 count | descriptors |
/// 00 01 | u16 root | value, padded]`. With the header seen in that one form,
/// each property is FOUND by its read flag and id from where the last one
/// ended, rather than at a fixed offset.
pub(crate) fn decode_vi_attr_reply(body: &[u8], ids: &[u32]) -> Result<Vec<Option<LvValue>>> {
    let mut out = Vec::with_capacity(ids.len());
    let mut at = 4;
    for &id in ids {
        let start = (at..body.len().saturating_sub(11))
            .step_by(4)
            .find(|&q| {
                body[q..q + 4] == 1u32.to_be_bytes() && body[q + 4..q + 8] == id.to_be_bytes()
            })
            .with_context(|| format!("property {id} is missing from the reply"))?;
        let mut r = Reader::new(&body[start + 8..]);
        let blk = r.u32()? as usize;
        let end = start + 12 + blk;
        ensure!(end <= body.len(), "property {id} overruns the reply");
        if blk == 0 {
            out.push(None);
        } else {
            let _tdsec = r.u32()?;
            let count = r.u32()?;
            ensure!(
                (1..=MAX_TYPE_DESCS).contains(&count),
                "property {id} has {count} type descriptors"
            );
            let table: Vec<TypeDesc> = (0..count).map(|_| r.type_desc()).collect::<Result<_>>()?;
            let _tops = r.u16()?;
            let root = r.u16()?;
            out.push(Some(r.value(&table, root, 0)?));
        }
        at = end;
    }
    Ok(out)
}

/// A VI's `Execution:State`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecState {
    /// The VI cannot run: a broken wire, a missing subVI.
    Bad,
    Idle,
    RunTopLevel,
    Running,
    /// A value this table does not know.
    Other(u32),
}

impl From<u32> for ExecState {
    fn from(v: u32) -> Self {
        match v {
            0 => ExecState::Bad,
            1 => ExecState::Idle,
            2 => ExecState::RunTopLevel,
            3 => ExecState::Running,
            other => ExecState::Other(other),
        }
    }
}

impl std::fmt::Display for ExecState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecState::Bad => write!(f, "Bad"),
            ExecState::Idle => write!(f, "Idle"),
            ExecState::RunTopLevel => write!(f, "Run top level"),
            ExecState::Running => write!(f, "Running"),
            ExecState::Other(v) => write!(f, "{v}"),
        }
    }
}

/// The integer an enum or unsigned numeric value carries.
pub(crate) fn unsigned_of(value: &LvValue) -> Result<u32> {
    match value {
        LvValue::I32(v) => Ok(*v as u32),
        LvValue::Other { data, .. } if data.len() <= 4 => {
            Ok(data.iter().fold(0u32, |acc, b| (acc << 8) | *b as u32))
        }
        other => bail!("expected an integer, got {other}"),
    }
}
