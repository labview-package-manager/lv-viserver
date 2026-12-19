//! VI-class methods invoked over `VIDoMethod`: Run VI, Save:Instrument and
//! the `Ctrl Val` family.

use crate::flatten::*;
use crate::path::encode_pth0;
use crate::value::*;
use anyhow::{Context, Result, ensure};
use std::path::Path;

// ---------------------------------------------------------------------------
// Methods
// ---------------------------------------------------------------------------

/// A VI-class method invoked through `VIDoMethod` (opcode 6).
///
/// Each implementation owns all three version-sensitive facts about one
/// method: its internal id, its parameter names and types, and its reply
/// layout. `Connection::invoke` supplies the transport. Adding a method means
/// adding a struct here and nothing else — and every encoding is regression-
/// tested byte-for-byte against a capture of LabVIEW's own client.
pub trait Method {
    /// What a successful reply decodes to.
    type Output;
    /// The internal method id. An observed enum value, not a published
    /// contract — re-validate per LabVIEW release.
    const ID: u32;
    /// The method's VI Server name, for error messages.
    const NAME: &'static str;
    /// Flatten the arguments (everything after the method id).
    fn encode_args(&self) -> Result<Vec<u8>>;
    /// Decode the reply body. Replies echo the parameter signature with the
    /// values stripped; methods that return data carry it between the
    /// return-type section and that echo.
    fn decode_reply(&self, body: &[u8]) -> Result<Self::Output>;
}

/// `VI: Run VI` — start the VI as if its Run button were pressed.
///
/// With `wait_until_done` the reply only arrives once the VI finishes, so the
/// connection's read timeout must cover the VI's runtime. `auto_dispose_ref`
/// hands the reference's lifetime to the VI: LabVIEW releases it the moment
/// the VI stops, and any later use of the refnum fails with 1026 — so it must
/// be false for the set → run → read-back pattern.
pub struct RunVi {
    pub wait_until_done: bool,
    pub auto_dispose_ref: bool,
}

impl Method for RunVi {
    type Output = ();
    const ID: u32 = 1003; // lvcore_lvprop_vi_run_vi
    const NAME: &'static str = "Run VI";

    fn encode_args(&self) -> Result<Vec<u8>> {
        Ok(method_args(
            &[
                param(
                    type_desc(TD_BOOL, Some("Wait until done"))?,
                    &[self.wait_until_done as u8],
                ),
                param(
                    type_desc(TD_BOOL, Some("Auto Dispose Ref"))?,
                    &[self.auto_dispose_ref as u8],
                ),
            ],
            None,
        ))
    }

    fn decode_reply(&self, _body: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// `VI: Save:Instrument` — an ordinary in-place save (*Save a Copy* and
/// *Without Diagram* both false).
///
/// This is the operation that makes relinking stick: opening a reference is
/// what makes LabVIEW resolve a VI's links, and saving is what persists the
/// resolved paths and recompiled code. Without it LabVIEW redoes the work on
/// every load and never writes anything.
///
/// Prefer checking whether the VI actually changed before calling this.
/// LabVIEW re-saves unconditionally when asked, and observed installs skip a
/// large share of files on that basis — one package had none of its 385 files
/// rewritten.
pub struct SaveInstrument<'a> {
    pub path: &'a Path,
}

impl Method for SaveInstrument<'_> {
    type Output = ();
    const ID: u32 = 1002; // lvcore_lvprop_vi_sve_instrument
    const NAME: &'static str = "Save:Instrument";

    fn encode_args(&self) -> Result<Vec<u8>> {
        Ok(method_args(
            &[
                param(
                    type_desc(TD_PATH, Some("Path to saved file"))?,
                    &encode_pth0(self.path)?,
                ),
                param(type_desc(TD_BOOL, Some("Save a Copy"))?, &[0]),
                param(type_desc(TD_BOOL, Some("Without Diagram"))?, &[0]),
            ],
            None,
        ))
    }

    fn decode_reply(&self, _body: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// `VI: Ctrl Val.Set` — write a front-panel control by label.
///
/// The value travels as a variant; LabVIEW answers error 91 if its inner type
/// does not match the control's.
pub struct CtrlValSet<'a> {
    pub control: &'a str,
    pub value: LvValue,
}

impl Method for CtrlValSet<'_> {
    type Output = ();
    const ID: u32 = 1051; // lvcore_lvprop_vi_set_cont_valuevrnt
    const NAME: &'static str = "Ctrl Val.Set";

    fn encode_args(&self) -> Result<Vec<u8>> {
        Ok(method_args(
            &[
                param(
                    type_desc(TD_STRING, Some("Control Name"))?,
                    &lv_string(self.control.as_bytes()),
                ),
                param(
                    type_desc(TD_VARIANT, Some("Value"))?,
                    &variant(&self.value)?,
                ),
            ],
            None,
        ))
    }

    fn decode_reply(&self, _body: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// Frame a single-descriptor return-type section:
/// `u32 inner length | u32 count (1) | descriptor | selector`.
pub(crate) fn single_return_type(td: Vec<u8>) -> Vec<u8> {
    let inner = 4 + td.len() + SINGLE_TD.len();
    let mut out = Vec::with_capacity(4 + inner);
    out.extend_from_slice(&(inner as u32).to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&td);
    out.extend_from_slice(&SINGLE_TD);
    out
}

/// Slice the returned data out of a reply that declared return types: it sits
/// between the echoed return-type section and the parameter echo, padded to
/// even length as a whole.
pub(crate) fn reply_data(body: &[u8]) -> Result<&[u8]> {
    ensure!(body.len() >= 16, "reply too short ({} bytes)", body.len());
    let section = u32::from_be_bytes(body[8..12].try_into().unwrap()) as usize;
    let types = u32::from_be_bytes(body[12..16].try_into().unwrap()) as usize;
    let (start, end) = (12 + 4 + types, 12 + section);
    ensure!(start <= end && end <= body.len(), "malformed method reply");
    Ok(&body[start..end])
}

/// `VI: Ctrl Val.Get` — read one front-panel object by label.
///
/// The value only comes back because the request declares its return type
/// (a variant named after the method's output terminal). LabVIEW's own client
/// omits that section when the output terminal is unwired — and then the
/// reply is an empty echo, err=0 and no data.
pub struct CtrlValGet<'a> {
    pub control: &'a str,
}

impl Method for CtrlValGet<'_> {
    type Output = LvValue;
    const ID: u32 = 1052; // lvcore_lvprop_vi_get_cont_valuevrnt
    const NAME: &'static str = "Ctrl Val.Get";

    fn encode_args(&self) -> Result<Vec<u8>> {
        Ok(method_args(
            &[param(
                type_desc(TD_STRING, Some("Control Name"))?,
                &lv_string(self.control.as_bytes()),
            )],
            Some(&single_return_type(type_desc(
                TD_VARIANT,
                Some("Get Control Value Variant"),
            )?)),
        ))
    }

    fn decode_reply(&self, body: &[u8]) -> Result<LvValue> {
        Reader::new(reply_data(body)?)
            .variant()
            .with_context(|| format!("decoding control {:?}", self.control))
    }
}

/// The return-type section `Ctrl Val.Get All` must declare: an array of
/// cluster{Name: String, Variant Data: Variant} named "Get All Control Values
/// Variant". Reproduced from a capture: the framing is generated and
/// understood, and so now is the array descriptor (see [`array_desc`]), but
/// clusters are still only transcribed.
pub(crate) const GET_ALL_RETURN_TYPES: [u8; 98] = [
    0x00, 0x00, 0x00, 0x5e, // section length, this field excluded
    0x00, 0x00, 0x00, 0x04, // four descriptors
    0x00, 0x0e, 0x40, 0x30, 0xff, 0xff, 0xff, 0xff, 0x04, b'N', b'a', b'm', b'e',
    0x00, // String "Name"
    0x00, 0x12, 0x40, 0x53, 0x0c, b'V', b'a', b'r', b'i', b'a', b'n', b't', b' ', b'D', b'a', b't',
    b'a', 0x00, // Variant "Variant Data"
    0x00, 0x0a, 0x00, 0x50, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x01, // cluster of descriptors 0 and 1
    0x00, 0x2c, 0x40, 0x40, 0x00, 0x01, 0xff, 0xff, 0xff, 0xff, 0x00,
    0x02, // array of descriptor 2
    0x1e, b'G', b'e', b't', b' ', b'A', b'l', b'l', b' ', b'C', b'o', b'n', b't', b'r', b'o', b'l',
    b' ', b'V', b'a', b'l', b'u', b'e', b's', b' ', b'V', b'a', b'r', b'i', b'a', b'n', b't',
    0x00, // its name
    0x00, 0x01, 0x00, 0x03, // one top-level type: descriptor 3, the array
];

/// `VI: Ctrl Val.Get All` — read one whole half of a front panel in a single
/// call, as (label, value) pairs.
///
/// Despite the name it does not return everything. `Controls` is a **selector,
/// not a filter**: TRUE gives the controls, FALSE gives the indicators, and
/// neither gives both. Verified against a live 2026 server on a panel with four
/// of each — TRUE returned exactly the four `… in`, FALSE exactly the four
/// `… out`. Reading a whole panel therefore costs two calls; see
/// [`Connection::ctrl_val_get_panel`].
pub struct CtrlValGetAll {
    /// TRUE selects the controls, FALSE the indicators.
    pub controls: bool,
}

impl Method for CtrlValGetAll {
    type Output = Vec<(String, LvValue)>;
    const ID: u32 = 1053; // lvcore_lvprop_vi_get_all_cont_valuvrnt
    const NAME: &'static str = "Ctrl Val.Get All";

    fn encode_args(&self) -> Result<Vec<u8>> {
        Ok(method_args(
            &[param(
                type_desc(TD_BOOL, Some("Controls"))?,
                &[self.controls as u8],
            )],
            Some(&GET_ALL_RETURN_TYPES),
        ))
    }

    fn decode_reply(&self, body: &[u8]) -> Result<Vec<(String, LvValue)>> {
        let mut r = Reader::new(reply_data(body)?);
        let n = r.u32()?;
        let mut out = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let name = r.lv_string()?;
            let value = r
                .variant()
                .with_context(|| format!("decoding control {name:?}"))?;
            out.push((String::from_utf8_lossy(&name).into_owned(), value));
        }
        Ok(out)
    }
}
