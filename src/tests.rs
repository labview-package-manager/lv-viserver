//! Tests pinned to captures of LabVIEW's own VI Server client.

use crate::connection::*;
use crate::flatten::*;
use crate::method::*;
use crate::path::encode_pth0;
use crate::property::*;
use crate::value::*;
#[allow(unused_imports)]
use anyhow::{Context, Result, bail, ensure};
use std::net::Ipv4Addr;
use std::path::Path;

/// The stamp every capture in this module carries, because they were all
/// taken against a LabVIEW 2026 server.
const CAPTURED_STAMP: [u8; 4] = [0x26, 0x00, 0x80, 0x00];

/// Restamp a capture of *our own* request with the version we actually
/// send.
///
/// We deliberately flatten at [`FLATTEN_VERSION`] (2020) rather than at the
/// 2026 the captures show, because a server rejects data stamped newer than
/// itself with error 122. Swapping the version word keeps every other byte
/// of the capture compared exactly, so the layout stays pinned while the
/// stamp is free to be the compatible one.
///
/// Only for expectations about what we *send*. Captures of what LabVIEW
/// sent us are decoder inputs and stay verbatim.
fn as_we_stamp_it(capture: &[u8]) -> Vec<u8> {
    let to = FLATTEN_VERSION.to_be_bytes();
    let mut out = capture.to_vec();
    let mut i = 0;
    while i + 4 <= out.len() {
        if out[i..i + 4] == CAPTURED_STAMP {
            out[i..i + 4].copy_from_slice(&to);
            i += 4;
        } else {
            i += 1;
        }
    }
    out
}

/// The stamp we send must be one no supported server can call too new.
#[test]
fn flatten_stamp_is_not_newer_than_the_oldest_supported_labview() {
    assert_eq!(
        FLATTEN_VERSION, 0x2000_8000,
        "LabVIEW 2020, the oldest lvpm supports; a newer stamp fails on an older server with 122"
    );
    assert!(
        FLATTEN_VERSION < u32::from_be_bytes(CAPTURED_STAMP),
        "the stamp must not exceed the servers we have captured against"
    );
}

/// The address at +28 is the only field of the handshake that varies, and
/// LabVIEW rejects a wrong one with 1379 — so pin where it lands and that
/// nothing else moves with it.
#[test]
fn hello_payload_carries_our_own_address() {
    let p = hello_payload(Ipv4Addr::LOCALHOST);
    assert_eq!(&p[28..32], &[127, 0, 0, 1]);
    assert_eq!(&p[0..4], &[0x26, 0x00, 0x80, 0x00], "version stamp");
    assert_eq!(&p[20..28], b"(Nobody)", "unauthenticated user name");
    // Beyond the length declared at +4 (0x1c = 28); LabVIEW ignores it.
    assert_eq!(&p[32..36], &[0, 0, 0, 0]);

    let q = hello_payload(Ipv4Addr::new(192, 168, 2, 11));
    assert_eq!(&q[28..32], &[192, 168, 2, 11]);
    assert_eq!(p[..28], q[..28], "only the address field may vary");
    assert_eq!(p[32..], q[32..], "only the address field may vary");
}

#[test]
fn encodes_a_windows_path_as_pth0() {
    let got = encode_pth0(Path::new(r"C:\Git\lvpm\tools\Set VI Server Logging.vi")).unwrap();
    // Byte-for-byte the record LabVIEW's own client sent for this path.
    let want: &[u8] = &[
        b'P', b'T', b'H', b'0', 0, 0, 0, 0x2e, 0, 0, 0, 5, 1, b'C', 3, b'G', b'i', b't', 4, b'l',
        b'v', b'p', b'm', 5, b't', b'o', b'o', b'l', b's', 0x18, b'S', b'e', b't', b' ', b'V',
        b'I', b' ', b'S', b'e', b'r', b'v', b'e', b'r', b' ', b'L', b'o', b'g', b'g', b'i', b'n',
        b'g', b'.', b'v', b'i',
    ];
    assert_eq!(got, want);
}

#[test]
fn forward_slashes_and_empty_components_are_tolerated() {
    let a = encode_pth0(Path::new(r"C:\Git\lvpm")).unwrap();
    let b = encode_pth0(Path::new("C:/Git//lvpm")).unwrap();
    assert_eq!(a, b);
}

#[test]
fn rejects_an_empty_path() {
    assert!(encode_pth0(Path::new("")).is_err());
}

/// The exact 194-byte argument block LabVIEW's own client sent when saving
/// this VI. If our encoder drifts from it, this fails.
#[test]
fn save_args_match_the_captured_invocation() {
    let got = SaveInstrument {
        path: Path::new(r"C:\Git\lvpm\tools\Set VI Server Logging.vi"),
    }
    .encode_args()
    .unwrap();
    let want: &[u8] = b"\x00\x00\x00\x04\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x10\
\x00\x00\x00\x5e\x00\x00\x00\x24\x00\x00\x00\x01\x00\x1c\x40\x32\xff\xff\xff\xff\
\x12Path to saved file\x00\x00\x01\x00\x00PTH0\x00\x00\x00\x2e\x00\x00\x00\x05\
\x01C\x03Git\x04lvpm\x05tools\x18Set VI Server Logging.vi\
\x00\x00\x00\x10\x00\x00\x00\x1e\x00\x00\x00\x18\x00\x00\x00\x01\x00\x10\x40\x21\
\x0bSave a Copy\x00\x01\x00\x00\x00\x00\x00\x00\
\x00\x10\x00\x00\x00\x22\x00\x00\x00\x1c\x00\x00\x00\x01\x00\x14\x40\x21\
\x0fWithout Diagram\x00\x01\x00\x00\x00\x00";
    assert_eq!(got.len(), 194, "argument block length");
    assert_eq!(got, want);
}

/// A longer path must only change the path parameter's block size.
#[test]
fn save_args_block_size_tracks_path_length() {
    let args = |p| SaveInstrument { path: Path::new(p) }.encode_args().unwrap();
    let short = args(r"C:\ab\cd.vi");
    let long = args(r"C:\ab\cdcdcdcdcd.vi");
    let size_of = |b: &[u8]| u32::from_be_bytes(b[16..20].try_into().unwrap());
    assert_eq!(
        size_of(&long) - size_of(&short),
        (long.len() - short.len()) as u32
    );
}

/// The hook pattern — wait for the VI, keep the reference alive — as
/// captured from the E2E test after the auto-dispose bug was fixed.
#[test]
fn run_vi_matches_the_captured_wait_no_dispose_invocation() {
    let got = RunVi {
        wait_until_done: true,
        auto_dispose_ref: false,
    }
    .encode_args()
    .unwrap();
    let want: &[u8] = b"\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x00\
\x00\x00\x00\x10\x00\x00\x00\x22\x00\x00\x00\x1c\x00\x00\x00\x01\x00\x14\x40\x21\
\x0fWait until done\x00\x01\x00\x00\x01\x00\
\x00\x00\x00\x10\x00\x00\x00\x24\x00\x00\x00\x1e\x00\x00\x00\x01\x00\x16\x40\x21\
\x10Auto Dispose Ref\x00\x00\x01\x00\x00\x00\x00";
    assert_eq!(got, want);
}

/// A parameterless method sends the argument header and nothing else: one
/// slot (the return slot), flags 0x01, no return-type section. That is the
/// tail of every `AppDoMethod` body lvpm sends.
#[test]
fn a_parameterless_method_sends_a_bare_argument_header() {
    assert_eq!(
        method_args(&[], None),
        b"\x00\x00\x00\x01\x00\x00\x00\x01\x00\x00\x00\x00"
    );
}

/// `Ctrl Val.Set` with a Dbl, an I32 and a Boolean — each byte-for-byte
/// the block LabVIEW's own client sent for the same control and value.
#[test]
fn ctrl_val_set_matches_the_captured_invocations() {
    let cases: [(&str, LvValue, &[u8]); 3] = [
        (
            "Double in",
            LvValue::Dbl(125.0),
            b"\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x00\
\x00\x00\x00\x10\x00\x00\x00\x30\x00\x00\x00\x1e\x00\x00\x00\x01\x00\x16\x40\x30\
\xff\xff\xff\xff\x0cControl Name\x00\x00\x01\x00\x00\x00\x00\x00\x09Double in\x00\
\x00\x00\x00\x10\x00\x00\x00\x34\x00\x00\x00\x12\x00\x00\x00\x01\x00\x0a\x40\x53\
\x05Value\x00\x01\x00\x00\
\x26\x00\x80\x00\x00\x00\x00\x01\x00\x05\x00\x0a\x00\x00\x01\x00\x00\
\x40\x5f\x40\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        ),
        (
            "Int32 in",
            LvValue::I32(125),
            b"\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x00\
\x00\x00\x00\x10\x00\x00\x00\x2e\x00\x00\x00\x1e\x00\x00\x00\x01\x00\x16\x40\x30\
\xff\xff\xff\xff\x0cControl Name\x00\x00\x01\x00\x00\x00\x00\x00\x08Int32 in\
\x00\x00\x00\x10\x00\x00\x00\x30\x00\x00\x00\x12\x00\x00\x00\x01\x00\x0a\x40\x53\
\x05Value\x00\x01\x00\x00\
\x26\x00\x80\x00\x00\x00\x00\x01\x00\x05\x00\x03\x00\x00\x01\x00\x00\
\x00\x00\x00\x7d\x00\x00\x00\x00\x00",
        ),
        (
            "Boolean in",
            LvValue::Bool(true),
            b"\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x00\
\x00\x00\x00\x10\x00\x00\x00\x30\x00\x00\x00\x1e\x00\x00\x00\x01\x00\x16\x40\x30\
\xff\xff\xff\xff\x0cControl Name\x00\x00\x01\x00\x00\x00\x00\x00\x0aBoolean in\
\x00\x00\x00\x10\x00\x00\x00\x2c\x00\x00\x00\x12\x00\x00\x00\x01\x00\x0a\x40\x53\
\x05Value\x00\x01\x00\x00\
\x26\x00\x80\x00\x00\x00\x00\x01\x00\x04\x00\x21\x00\x01\x00\x00\x01\x00\x00\x00\x00\x00",
        ),
    ];
    for (control, value, want) in cases {
        let got = CtrlValSet { control, value }.encode_args().unwrap();
        assert_eq!(got, as_we_stamp_it(want), "Ctrl Val.Set {control:?}");
    }
}

/// A string value has no capture with an unnamed descriptor (the E2E VI's
/// flattened control carried its label), so check the derived layout.
#[test]
fn ctrl_val_set_string_uses_the_derived_layout() {
    let got = CtrlValSet {
        control: "String in",
        value: LvValue::Str("Hello".into()),
    }
    .encode_args()
    .unwrap();
    // The variant: version, one descriptor (unnamed String), selector,
    // u32-length string, no attributes, plus one byte of block padding.
    let tail: &[u8] = b"\x26\x00\x80\x00\x00\x00\x00\x01\x00\x08\x00\x30\xff\xff\xff\xff\
\x00\x01\x00\x00\x00\x00\x00\x05Hello\x00\x00\x00\x00\x00";
    assert!(
        got.ends_with(&as_we_stamp_it(tail)),
        "variant layout drifted"
    );
}

/// The exact variant LabVIEW returned for a two-element string array, from
/// the loopback capture of `CTRL Val Set Get Test.vi`. Two descriptors:
/// the element's, then the array's, which points back at it by index. The
/// data is rooted at the array — the `00 01 00 01` a scalar sends as
/// `00 01 00 00`.
const CAPTURED_STRING_ARRAY: &[u8] = b"\x26\x00\x80\x00\x00\x00\x00\x02\
\x00\x16\x40\x30\xff\xff\xff\xff\x0cString out 2\x00\
\x00\x1e\x40\x40\x00\x01\xff\xff\xff\xff\x00\x00\x10String Array out\x00\
\x00\x01\x00\x01\
\x00\x00\x00\x02\x00\x00\x00\x07Hello 1\x00\x00\x00\x07Hello 2\
\x00\x00\x00\x00";

#[test]
fn decodes_the_captured_string_array() {
    let got = Reader::new(CAPTURED_STRING_ARRAY).variant().unwrap();
    assert_eq!(
        got,
        LvValue::Array {
            elem: TD_STRING,
            shape: vec![2],
            items: vec![
                LvValue::Str("Hello 1".into()),
                LvValue::Str("Hello 2".into())
            ],
        }
    );
    assert_eq!(got.to_string(), r#"["Hello 1", "Hello 2"]"#);
}

/// A Windows path as this platform spells the same place: unchanged on
/// Windows; elsewhere the drive goes and the separators turn, so the round
/// trips below check the decoder the platform actually runs.
fn native(windows_path: &str) -> String {
    if cfg!(windows) {
        return windows_path.to_string();
    }
    let rest = windows_path
        .split_once(':')
        .map_or(windows_path, |(_, r)| r);
    rest.replace('\\', "/")
}

/// `encode_pth0` is already pinned against a capture, so decoding is
/// checked by round-tripping the very record LabVIEW's own client sent.
#[test]
fn decodes_a_pth0_record() {
    let path = native(r"C:\Git\lvpm\tools\Set VI Server Logging.vi");
    let encoded = encode_pth0(Path::new(&path)).unwrap();
    assert_eq!(Reader::new(&encoded).pth0().unwrap(), path);

    // "Not A Path" carries kind 2 and no components.
    let nap: &[u8] = b"PTH0\x00\x00\x00\x04\x00\x02\x00\x00";
    assert_eq!(Reader::new(nap).pth0().unwrap(), "<Not A Path>");

    // And anything that is not a PTH0 fails rather than being guessed at.
    assert!(
        Reader::new(b"XXXX\x00\x00\x00\x04\x00\x00\x00\x00")
            .pth0()
            .is_err()
    );
}

/// What LabVIEW 2026 Q3 on Linux answered for `Application Directory.vi`:
/// the same record as on Windows, minus a drive. Read back as `usr\local\...`
/// it would name a relative path under the working directory.
#[cfg(target_os = "linux")]
#[test]
fn decodes_a_linux_pth0_record_as_a_rooted_path() {
    let rec = b"PTH0\x00\x00\x00\x13\x00\x00\x00\x03\x03usr\x05local\x04x.vi";
    assert_eq!(Reader::new(rec).pth0().unwrap(), "/usr/local/x.vi");
    let root = b"PTH0\x00\x00\x00\x04\x00\x00\x00\x00";
    assert_eq!(Reader::new(root).pth0().unwrap(), "/");
    let relative = b"PTH0\x00\x00\x00\x09\x00\x01\x00\x01\x04x.vi";
    assert_eq!(Reader::new(relative).pth0().unwrap(), "x.vi");
    assert_eq!(encode_pth0(Path::new("/usr/local/x.vi")).unwrap(), rec);
}

/// The action-info variant a hook VI's `Variant` control receives: named
/// attributes after the data, each an lv-string name and a complete
/// flattened variant. Derived from LabVIEW's flattened-data layout; the
/// live check is the DQMH hook pair actually honouring `Quiet Mode`.
#[test]
fn round_trips_a_variant_with_attributes() {
    let v = LvValue::Variant {
        value: Box::new(LvValue::Str("lvpm".into())),
        attrs: vec![
            ("Quiet Mode".into(), LvValue::Bool(true)),
            (
                "Package Name".into(),
                LvValue::Str("delacor_lib_dqmh_documentation".into()),
            ),
            (
                "Files Installed".into(),
                LvValue::array(vec![LvValue::Path(native(r"C:\lv\vi.lib\a.vi"))]).unwrap(),
            ),
        ],
    };
    let flat = variant(&v).unwrap();
    // Attribute count sits where a bare value writes zero.
    assert_eq!(Reader::new(&flat).variant().unwrap(), v);

    // And a bare value still ends in a zero attribute count.
    let bare = variant(&LvValue::I32(7)).unwrap();
    assert_eq!(&bare[bare.len() - 4..], &[0, 0, 0, 0]);
}

/// The relink VI reports the files it touched as an array of paths, which
/// is a `TD_PATH` element inside the array framing the captures pinned.
#[test]
fn round_trips_an_array_of_paths() {
    let v = LvValue::array(vec![
        LvValue::Path(native(
            r"C:\Program Files\National Instruments\LabVIEW 2026\vi.lib\a.vi",
        )),
        LvValue::Path(native(
            r"C:\Program Files\National Instruments\LabVIEW 2026\vi.lib\b.vi",
        )),
    ])
    .unwrap();
    let flat = variant(&v).unwrap();
    // Two descriptors, the array rooted at index 1, exactly as for strings.
    assert_eq!(
        &flat[4..8],
        b"\x00\x00\x00\x02",
        "element + array descriptors"
    );
    assert_eq!(
        &flat[8..16],
        b"\x00\x08\x00\x32\xff\xff\xff\xff",
        "unnamed Path element"
    );
    assert_eq!(Reader::new(&flat).variant().unwrap(), v);
}

/// The descriptor names in the capture are stale — LabVIEW ignores them —
/// so our encoder writes unnamed ones. Everything else must match what the
/// capture showed: two descriptors, the array rooted at index 1, and the
/// data as a u32 count followed by the packed elements.
#[test]
fn encodes_a_string_array_the_way_the_capture_reads_it() {
    let v = LvValue::array(vec![
        LvValue::Str("Hello 1".into()),
        LvValue::Str("Hello 2".into()),
    ])
    .unwrap();
    let want: &[u8] = b"\x26\x00\x80\x00\x00\x00\x00\x02\
\x00\x08\x00\x30\xff\xff\xff\xff\
\x00\x0c\x00\x40\x00\x01\xff\xff\xff\xff\x00\x00\
\x00\x01\x00\x01\
\x00\x00\x00\x02\x00\x00\x00\x07Hello 1\x00\x00\x00\x07Hello 2\
\x00\x00\x00\x00";
    assert_eq!(variant(&v).unwrap(), as_we_stamp_it(want));
    assert_eq!(Reader::new(&variant(&v).unwrap()).variant().unwrap(), v);
}

/// The array descriptor carries no element type of its own, so a Dbl, I32
/// or Boolean array must differ from a String array only in the element
/// descriptor and the flattened data. Derived, not captured — the test VI
/// has no numeric array yet.
#[test]
fn numeric_arrays_reuse_the_string_array_framing() {
    let cases: [(LvValue, &[u8], &[u8]); 3] = [
        // element descriptor        flattened element
        (
            LvValue::Dbl(1.0),
            b"\x00\x05\x00\x0a\x00",
            b"\x3f\xf0\x00\x00\x00\x00\x00\x00",
        ),
        (
            LvValue::I32(125),
            b"\x00\x05\x00\x03\x00",
            b"\x00\x00\x00\x7d",
        ),
        (LvValue::Bool(true), b"\x00\x04\x00\x21", b"\x01"),
    ];
    for (elem, td, data) in cases {
        let v = LvValue::array(vec![elem.clone()]).unwrap();
        let mut want = b"\x26\x00\x80\x00\x00\x00\x00\x02".to_vec();
        want.extend_from_slice(td);
        // The array descriptor is the same twelve bytes every time: unnamed,
        // one dimension of variable size, element = descriptor 0.
        want.extend_from_slice(b"\x00\x0c\x00\x40\x00\x01\xff\xff\xff\xff\x00\x00");
        want.extend_from_slice(b"\x00\x01\x00\x01\x00\x00\x00\x01");
        want.extend_from_slice(data);
        want.extend_from_slice(b"\x00\x00\x00\x00");
        let want = as_we_stamp_it(&want);
        assert_eq!(variant(&v).unwrap(), want, "{elem} array");
        assert_eq!(
            Reader::new(&want).variant().unwrap(),
            v,
            "{elem} array round trip"
        );
    }
}

#[test]
fn empty_and_malformed_arrays() {
    let empty = LvValue::empty_array(TD_I32);
    assert_eq!(
        Reader::new(&variant(&empty).unwrap()).variant().unwrap(),
        empty
    );
    assert!(
        LvValue::array(vec![]).is_err(),
        "an empty array needs its type stated"
    );
    assert!(
        LvValue::array(vec![LvValue::I32(1), LvValue::Dbl(1.0)]).is_err(),
        "mixed element types"
    );
    // A truncated element must fail, not panic.
    let short = &CAPTURED_STRING_ARRAY[..CAPTURED_STRING_ARRAY.len() - 20];
    assert!(Reader::new(short).variant().is_err());
}

/// The 2-D Int32 array LabVIEW returned for `Int32 2D Array out`, from the
/// same capture. The array descriptor carries one `ffffffff` per
/// dimension, and the data one `u32` length per dimension before the
/// elements, row-major.
const CAPTURED_2D_I32: &[u8] = b"\x26\x00\x80\x00\x00\x00\x00\x02\
\x00\x19\x40\x03\x00\x12Int32 2D Array out\x00\
\x00\x24\x40\x40\x00\x02\xff\xff\xff\xff\xff\xff\xff\xff\x00\x00\x12Int32 2D Array out\x00\
\x00\x01\x00\x01\
\x00\x00\x00\x02\x00\x00\x00\x02\
\x00\x00\x00\x02\x00\x00\x00\x03\x00\x00\x00\x0c\x00\x00\x00\x17\
\x00\x00\x00\x00";

#[test]
fn decodes_the_captured_2d_int32_array() {
    let got = Reader::new(CAPTURED_2D_I32).variant().unwrap();
    assert_eq!(
        got,
        LvValue::Array {
            elem: TD_I32,
            shape: vec![2, 2],
            items: vec![
                LvValue::I32(2),
                LvValue::I32(3),
                LvValue::I32(12),
                LvValue::I32(23)
            ],
        }
    );
    assert_eq!(got.to_string(), "[[2, 3], [12, 23]]");
}

/// The variant LabVIEW's **own client** sent to write `Int32 2D Array in`.
/// It writes the array descriptor unnamed, which is what our encoder does,
/// so this pins the encoder against LabVIEW rather than against ourselves.
/// Only the element descriptor differs: LabVIEW names it `"Numeric"`.
#[test]
fn encodes_a_2d_int32_array_like_labviews_own_client() {
    let theirs: &[u8] = b"\x26\x00\x80\x00\x00\x00\x00\x02\
\x00\x0d\x40\x03\x00\x07Numeric\
\x00\x10\x00\x40\x00\x02\xff\xff\xff\xff\xff\xff\xff\xff\x00\x00\
\x00\x01\x00\x01\
\x00\x00\x00\x02\x00\x00\x00\x02\
\x00\x00\x00\x01\x00\x00\x00\x02\x00\x00\x00\x0b\x00\x00\x00\x16\
\x00\x00\x00\x00";
    let v = LvValue::array_nd(
        vec![2, 2],
        vec![
            LvValue::I32(1),
            LvValue::I32(2),
            LvValue::I32(11),
            LvValue::I32(22),
        ],
    )
    .unwrap();
    let ours = variant(&v).unwrap();

    // Identical but for the element descriptor's name, which LabVIEW
    // ignores: ours is the unnamed `00 05 00 03 00`, theirs the named
    // `00 0d 40 03 00 07 "Numeric" 00`.
    // The version word is deliberately ours, not theirs — see FLATTEN_VERSION.
    assert_eq!(
        &ours[..4],
        &FLATTEN_VERSION.to_be_bytes(),
        "our flatten stamp"
    );
    assert_eq!(&ours[4..8], &theirs[4..8], "descriptor count");
    assert_eq!(&ours[8..13], b"\x00\x05\x00\x03\x00", "unnamed I32 element");
    assert_eq!(
        &ours[13..],
        &theirs[21..],
        "array descriptor, root and data"
    );

    // And LabVIEW's own bytes decode back to the value it was sent.
    assert_eq!(Reader::new(theirs).variant().unwrap(), v);
    assert_eq!(Reader::new(&ours).variant().unwrap(), v);
}

#[test]
fn rejects_a_shape_that_does_not_match_its_elements() {
    assert!(LvValue::array_nd(vec![2, 2], vec![LvValue::I32(1)]).is_err());
    assert!(LvValue::array_nd(vec![], vec![]).is_err());
    // A corrupt dimension count must not make us allocate for it.
    let mut bad = CAPTURED_2D_I32.to_vec();
    // The first dimension's length sits after both descriptors and the root
    // index: 8 + 25 + 36 + 4.
    bad[73..77].copy_from_slice(&0x00ff_ffff_u32.to_be_bytes());
    assert!(Reader::new(&bad).variant().is_err());
}

/// The whole panel in one call, from the second capture: six controls
/// including a 1-D string array and a 2-D I32 array, exactly as LabVIEW
/// sent them. Unlike the reconstructed reply above this is the raw 604
/// bytes off the wire, so it pins `reply_data`'s slicing too.
#[test]
fn ctrl_val_get_all_decodes_a_panel_holding_arrays() {
    let reply: &[u8] = b"\x00\x00\x00\x02\x00\x00\x00!\x00\x00\x02.\x00\x00\x00^\x00\x00\x00\x04\x00\x0e@0\xff\xff\
\xff\xff\x04Name\x00\x00\x12@S\x0cVariant Data\x00\x00\x0a\x00P\x00\x02\x00\x00\x00\x01\x00,\
@@\x00\x01\xff\xff\xff\xff\x00\x02\x1eGet All Control Values Variant\x00\x00\x01\x00\x03\x00\
\x00\x00\x06\x00\x00\x00\x0aDouble out&\x00\x80\x00\x00\x00\x00\x01\x00\x11@\x0a\x00\x0aDoub\
le out\x00\x00\x01\x00\x00@_\x80\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x09Int32 ou\
t&\x00\x80\x00\x00\x00\x00\x01\x00\x0f@\x03\x00\x09Int32 out\x00\x01\x00\x00\x00\x00\x00~\
\x00\x00\x00\x00\x00\x00\x00\x0bBoolean out&\x00\x80\x00\x00\x00\x00\x01\x00\x10@!\x0bBoolea\
n out\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x0aString out&\x00\x80\x00\x00\x00\x00\
\x01\x00\x14@0\xff\xff\xff\xff\x0aString out\x00\x00\x01\x00\x00\x00\x00\x00\x0dHello_aStrin\
g\x00\x00\x00\x00\x00\x00\x00\x10String Array out&\x00\x80\x00\x00\x00\x00\x02\x00\x16@0\xff\
\xff\xff\xff\x0cString out 2\x00\x00\x1e@@\x00\x01\xff\xff\xff\xff\x00\x00\x10String Array o\
ut\x00\x00\x01\x00\x01\x00\x00\x00\x02\x00\x00\x00\x07Hello 1\x00\x00\x00\x07Hello 2\x00\x00\
\x00\x00\x00\x00\x00\x12Int32 2D Array out&\x00\x80\x00\x00\x00\x00\x02\x00\x19@\x03\x00\x12\
Int32 2D Array out\x00\x00$@@\x00\x02\xff\xff\xff\xff\xff\xff\xff\xff\x00\x00\x12Int32 2D Ar\
ray out\x00\x00\x01\x00\x01\x00\x00\x00\x02\x00\x00\x00\x02\x00\x00\x00\x02\x00\x00\x00\x03\
\x00\x00\x00\x0c\x00\x00\x00\x17\x00\x00\x00\x00\x00\x00\x00\x00\x10\x00\x00\x00\x1a\x00\x00\
\x00\x16\x00\x00\x00\x01\x00\x0e@!\x08Controls\x00\x00\x01\x00\x00";
    let got = CtrlValGetAll { controls: false }
        .decode_reply(reply)
        .unwrap();
    let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "Double out",
            "Int32 out",
            "Boolean out",
            "String out",
            "String Array out",
            "Int32 2D Array out"
        ]
    );
    assert_eq!(got[4].1.to_string(), r#"["Hello 1", "Hello 2"]"#);
    assert_eq!(
        got[5].1,
        LvValue::Array {
            elem: TD_I32,
            shape: vec![2, 2],
            items: vec![
                LvValue::I32(2),
                LvValue::I32(3),
                LvValue::I32(12),
                LvValue::I32(23)
            ],
        }
    );
    assert_eq!(got[5].1.to_string(), "[[2, 3], [12, 23]]");
}

/// `Ctrl Val.Get All` including indicators, byte-for-byte the captured
/// request. The return-type section is itself from this capture, so what
/// this really pins down is the framing and the Controls parameter.
#[test]
fn ctrl_val_get_all_matches_the_captured_invocation() {
    let got = CtrlValGetAll { controls: false }.encode_args().unwrap();
    let mut want = vec![
        0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x21, 0x00, 0x00, 0x00, 0x62,
    ];
    want.extend_from_slice(&GET_ALL_RETURN_TYPES);
    want.extend_from_slice(
        b"\x00\x00\x00\x10\x00\x00\x00\x1c\x00\x00\x00\x16\x00\x00\x00\x01\
\x00\x0e\x40\x21\x08Controls\x00\x00\x01\x00\x00\x00\x00",
    );
    assert_eq!(got, want);
}

/// The captured 366-byte `Ctrl Val.Get All` reply: four named variants —
/// Dbl, I32, Boolean, String — after the E2E VI incremented its inputs.
#[test]
fn ctrl_val_get_all_decodes_the_captured_reply() {
    let reply: &[u8] = &{
        let mut r = vec![
            0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x21, 0x00, 0x00, 0x01, 0x40,
        ];
        r.extend_from_slice(&GET_ALL_RETURN_TYPES);
        // Array of four (Name, Variant Data) pairs...
        r.extend_from_slice(b"\x00\x00\x00\x04");
        r.extend_from_slice(b"\x00\x00\x00\x0aDouble out\x26\x00\x80\x00\x00\x00\x00\x01\
\x00\x11\x40\x0a\x00\x0aDouble out\x00\x00\x01\x00\x00\x40\x5f\x80\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        r.extend_from_slice(
            b"\x00\x00\x00\x09Int32 out\x26\x00\x80\x00\x00\x00\x00\x01\
\x00\x0f\x40\x03\x00\x09Int32 out\x00\x01\x00\x00\x00\x00\x00\x7e\x00\x00\x00\x00",
        );
        r.extend_from_slice(
            b"\x00\x00\x00\x0bBoolean out\x26\x00\x80\x00\x00\x00\x00\x01\
\x00\x10\x40\x21\x0bBoolean out\x00\x01\x00\x00\x00\x00\x00\x00\x00",
        );
        r.extend_from_slice(
            b"\x00\x00\x00\x0aString out\x26\x00\x80\x00\x00\x00\x00\x01\
\x00\x14\x40\x30\xff\xff\xff\xff\x0aString out\x00\x00\x01\x00\x00\
\x00\x00\x00\x0dHello_aString\x00\x00\x00\x00",
        );
        // ...then the echoed Controls parameter, value stripped.
        r.extend_from_slice(
            b"\x00\x00\x00\x10\x00\x00\x00\x1a\x00\x00\x00\x16\x00\x00\x00\x01\
\x00\x0e\x40\x21\x08Controls\x00\x00\x01\x00\x00",
        );
        assert_eq!(r.len(), 366, "reply reconstruction");
        r
    };
    let got = CtrlValGetAll { controls: false }
        .decode_reply(reply)
        .unwrap();
    assert_eq!(
        got,
        vec![
            ("Double out".to_string(), LvValue::Dbl(126.0)),
            ("Int32 out".to_string(), LvValue::I32(126)),
            ("Boolean out".to_string(), LvValue::Bool(false)),
            (
                "String out".to_string(),
                LvValue::Str("Hello_aString".into())
            ),
        ]
    );
}

/// `Ctrl Val.Get` with the return type declared, byte-for-byte the request
/// LabVIEW's own client sent once the output terminal was wired.
#[test]
fn ctrl_val_get_matches_the_captured_invocation() {
    let got = CtrlValGet {
        control: "Double out",
    }
    .encode_args()
    .unwrap();
    let want: &[u8] = b"\x00\x00\x00\x02\x00\x00\x00\x21\x00\x00\x00\x2a\
\x00\x00\x00\x26\x00\x00\x00\x01\x00\x1e\x40\x53\x19Get Control Value Variant\x00\x01\x00\x00\
\x00\x00\x00\x10\x00\x00\x00\x30\x00\x00\x00\x1e\x00\x00\x00\x01\x00\x16\x40\x30\
\xff\xff\xff\xff\x0cControl Name\x00\x00\x01\x00\x00\x00\x00\x00\x0aDouble out";
    assert_eq!(got, want);
}

/// Two captured `Ctrl Val.Get` replies: the variant sits between the
/// echoed return-type section and the parameter echo, padded to even.
#[test]
fn ctrl_val_get_decodes_the_captured_replies() {
    let head: &[u8] = b"\x00\x00\x00\x02\x00\x00\x00\x21";
    let types: &[u8] = b"\x00\x00\x00\x26\x00\x00\x00\x01\
\x00\x1e\x40\x53\x19Get Control Value Variant\x00\x01\x00\x00";
    let echo: &[u8] = b"\x00\x00\x00\x10\x00\x00\x00\x22\x00\x00\x00\x1e\x00\x00\x00\x01\
\x00\x16\x40\x30\xff\xff\xff\xff\x0cControl Name\x00\x00\x01\x00\x00";
    let cases: [(&[u8], u8, LvValue); 2] = [
        (
            // "Double out" = 126.0, one pad byte after the attributes.
            b"\x26\x00\x80\x00\x00\x00\x00\x01\x00\x11\x40\x0a\x00\x0aDouble out\x00\
\x00\x01\x00\x00\x40\x5f\x80\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            0x54,
            LvValue::Dbl(126.0),
        ),
        (
            // "Boolean out" = false.
            b"\x26\x00\x80\x00\x00\x00\x00\x01\x00\x10\x40\x21\x0bBoolean out\
\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00",
            0x4c,
            LvValue::Bool(false),
        ),
    ];
    for (data, section, want) in cases {
        let mut reply = head.to_vec();
        reply.extend_from_slice(&(section as u32).to_be_bytes());
        reply.extend_from_slice(types);
        reply.extend_from_slice(data);
        reply.extend_from_slice(echo);
        let got = CtrlValGet { control: "x" }.decode_reply(&reply).unwrap();
        assert_eq!(got, want);
    }
}

/// Values of odd flattened length must pad to even inside a parameter
/// block, keeping the block walkable.
#[test]
fn parameter_values_pad_to_even_length() {
    let p = param(type_desc(TD_BOOL, Some("Controls")).unwrap(), &[1]);
    assert_eq!(p.len() % 2, 0);
    let blk = u32::from_be_bytes(p[4..8].try_into().unwrap()) as usize;
    assert_eq!(p.len(), 8 + blk);
    assert_eq!(&p[p.len() - 2..], &[1, 0]);
}

#[test]
fn unsupported_values_refuse_to_encode() {
    let v = LvValue::Other {
        code: 0x08,
        data: vec![0; 8],
    };
    assert!(
        CtrlValSet {
            control: "x",
            value: v
        }
        .encode_args()
        .is_err()
    );
}

// ---- VIAttrVector (issue #78), captured 2026-11-26 from LabVIEW 2026 Q3's
// own client through a logging proxy, and from our reads of the same VI.

fn unhex(s: &str) -> Vec<u8> {
    let s: String = s.split_whitespace().collect();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// LabVIEW's client reading seven Execution properties, two of them wired.
const CAPTURED_ATTR_READ: &str = "7b30003c 00000002 00000007 \
    00000001 0000022d 00000040 0000003b 00000001 003340170004034261640449646c650d52756e20746f70206c6576656c0752756e6e696e6700000a457865632e537461746500 00010000 00 \
    00000001 0000020d 00000022 0000001e 00000001 0016402110457865632e49735265656e7472616e7400 00010000 \
    00000001 00000206 00000000 \
    00000001 0000020e 00000000 \
    00000001 0000022f 00000000 \
    00000001 0000020c 00000000 \
    00000001 0000022b 00000000 \
    00000200";

/// LabVIEW's answer to it: Execution:State Idle, Is Reentrant false.
const CAPTURED_ATTR_REPLY: &str = "000000070000000000000000000000010000022d000000440000003b00000001003340170004034261640449646c650d52756e20746f70206c6576656c0752756e6e696e6700000a457865632e537461746500000100000000000100000000010000020d000000240000001e000000010016402110457865632e49735265656e7472616e7400000100000000000000010000020600000000000000010000020e00000000000000010000022f00000000000000010000020c00000000000000010000022b0000000000000000";

#[test]
fn a_property_read_matches_labviews_own_client_byte_for_byte() {
    let state = unhex(
        "003340170004034261640449646c650d52756e20746f70206c6576656c0752756e6e696e6700000a457865632e537461746500",
    );
    let reentrant = unhex("0016402110457865632e49735265656e7472616e7400");
    let body = vi_attr_read_body(
        VIRef(0x7b30_003c),
        &[
            (557, Some(state)),
            (525, Some(reentrant)),
            (518, None),
            (526, None),
            (559, None),
            (524, None),
            (555, None),
        ],
    );
    assert_eq!(body, unhex(CAPTURED_ATTR_READ));
}

#[test]
fn decodes_the_captured_property_reply() {
    let values = decode_vi_attr_reply(
        &unhex(CAPTURED_ATTR_REPLY),
        &[557, 525, 518, 526, 559, 524, 555],
    )
    .unwrap();
    assert_eq!(values.len(), 7);
    let state = values[0].as_ref().expect("Execution:State was declared");
    assert_eq!(
        ExecState::from(unsigned_of(state).unwrap()),
        ExecState::Idle
    );
    assert_eq!(values[1], Some(LvValue::Bool(false)));
    assert!(values[2..].iter().all(Option::is_none));
}

#[test]
fn an_enum_property_is_declared_with_no_items() {
    assert_eq!(enum_desc(TD_ENUM_U32), unhex("0007 0017 0000 00"));
    let body = vi_attr_read_body(VIRef(1), &[(PROP_EXEC_STATE, Some(enum_desc(TD_ENUM_U32)))]);
    // blk = 4 + tdsec (15) = 19, padded to 20
    assert_eq!(
        body,
        unhex(
            "00000001 00000002 00000001 00000001 0000022d 00000014 0000000f 00000001 00070017000000 00010000 00 00000200"
        )
    );
}

#[test]
fn decodes_execution_state_read_with_the_label_free_enum() {
    // our own reads of a VI that runs and of one whose subVI is gone
    let idle = "000000010000000000000000000000010000022d000000180000000f000000010007001700000000010000000000010000000000";
    let bad = "000000010000000000000000000000010000022d000000180000000f000000010007001700000000010000000000000000000000";
    for (reply, want) in [(idle, ExecState::Idle), (bad, ExecState::Bad)] {
        let values = decode_vi_attr_reply(&unhex(reply), &[PROP_EXEC_STATE]).unwrap();
        let state = values[0].as_ref().unwrap();
        assert_eq!(ExecState::from(unsigned_of(state).unwrap()), want);
    }
}

#[test]
fn a_property_missing_from_the_reply_is_an_error() {
    let err = decode_vi_attr_reply(&unhex(CAPTURED_ATTR_REPLY), &[648]).unwrap_err();
    assert!(err.to_string().contains("property 648 is missing"), "{err}");
}
