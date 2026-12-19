//! LabVIEW's flattened path, `PTH0`, as the path it names on this machine.
//!
//! The record's bytes are read and written by lv-file-format's [`Pth`]; this
//! module only says what a record means here: a symbolic root such as
//! `<vilib>`, a relative path's "up" steps, and a drive letter's colon. VI
//! Server sends paths this way, and a VI's `LIvi`/`LIbd` linker blocks store
//! them the same way, so lvpm-core's linker reads its links through this too.

use anyhow::{Result, bail};
use lv_file_format::{PathEncoding, PathKind, Pth};
use std::path::Path;

/// Where a link's path starts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Kind {
    Absolute,
    Relative,
    /// Under a LabVIEW search root such as `<vilib>`; the root is not among
    /// the components.
    Symbolic(Root),
    /// LabVIEW's "not a path".
    NotAPath,
    /// A kind this reader does not follow, as written. Only 3, a UNC path,
    /// reaches here: lv-file-format refuses any kind above 3.
    Other(u16),
}

/// A symbolic path's root, as LabVIEW writes it between angle brackets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Root {
    ViLib,
    UserLib,
    InstrLib,
    /// Any other `<...>`, as written, brackets included.
    Other(String),
}

impl Root {
    /// The root as LabVIEW writes it, brackets included.
    pub fn text(&self) -> &str {
        match self {
            Root::ViLib => "<vilib>",
            Root::UserLib => "<userlib>",
            Root::InstrLib => "<instrlib>",
            Root::Other(text) => text,
        }
    }

    /// The folder of a LabVIEW installation (and of a venv package's `1/`
    /// tree) that this root names. None for a root lvpm does not resolve.
    pub fn folder(&self) -> Option<&'static str> {
        match self {
            Root::ViLib => Some("vi.lib"),
            Root::UserLib => Some("user.lib"),
            Root::InstrLib => Some("instr.lib"),
            Root::Other(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Component {
    Name(String),
    /// One folder up: an empty component of a relative path.
    Up,
}

/// The path a `PTH0` record holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LinkPath {
    pub kind: Kind,
    pub components: Vec<Component>,
}

impl LinkPath {
    /// The path as this machine writes it. A drive letter, which LabVIEW
    /// stores as a bare component, gets its colon back; a Linux path has one
    /// root and no drives, so an absolute one is rooted again.
    pub fn to_path_string(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        match &self.kind {
            Kind::NotAPath => return "<Not A Path>".to_string(),
            Kind::Symbolic(root) => parts.push(root.text().to_string()),
            Kind::Absolute | Kind::Relative | Kind::Other(_) => {}
        }
        parts.extend(self.components.iter().map(|c| match c {
            Component::Name(name) => name.clone(),
            Component::Up => "..".to_string(),
        }));
        #[cfg(windows)]
        {
            if self.kind == Kind::Absolute
                && let Some(first) = parts.first_mut()
                && first.len() == 1
                && first.chars().all(|c| c.is_ascii_alphabetic())
            {
                first.push(':');
            }
            parts.join("\\")
        }
        #[cfg(not(windows))]
        {
            let rooted = matches!(self.kind, Kind::Absolute | Kind::Symbolic(_));
            format!("{}{}", if rooted { "/" } else { "" }, parts.join("/"))
        }
    }
}

/// A name as LabVIEW wrote it: UTF-8 when it is valid, and otherwise in the
/// system codepage, read byte for byte as Latin-1. That is lossless, so two
/// different names stay different, which a lossy UTF-8 decode would not do.
fn lv_name(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// Read one flattened `PTH0` record from the start of `b`, and how many bytes
/// it took. The inverse of [`encode_pth0`]. Kind 0 is an absolute path
/// (symbolic when the first component is `<...>`), 1 a relative one, 2
/// LabVIEW's "not a path" and 3 a UNC path, kept as [`Kind::Other`]. Any
/// other kind is an error, and so is a record whose length field is 0: read
/// as an absolute path with no components it would name the root.
pub fn decode_pth0(b: &[u8]) -> Result<(LinkPath, usize)> {
    let (record, used) = Pth::parse_prefix(b)?;
    if record.encoding != PathEncoding::Pth0 {
        bail!("expected a PTH0 record, got {:?}", record.encoding);
    }
    if record.zero_length {
        bail!("PTH0 record with length 0");
    }
    let names: Vec<String> = record.components.iter().map(|c| lv_name(c)).collect();
    let (kind, names) = match (record.kind, names.split_first()) {
        (PathKind::NotAPath, _) => (Kind::NotAPath, Vec::new()),
        (PathKind::Absolute, Some((root, rest)))
            if root.starts_with('<') && root.ends_with('>') =>
        {
            let root = match root.as_str() {
                "<vilib>" => Root::ViLib,
                "<userlib>" => Root::UserLib,
                "<instrlib>" => Root::InstrLib,
                other => Root::Other(other.to_string()),
            };
            (Kind::Symbolic(root), rest.to_vec())
        }
        (PathKind::Absolute, _) => (Kind::Absolute, names),
        (PathKind::Relative, _) => (Kind::Relative, names),
        (PathKind::Unc, _) => (Kind::Other(3), names),
    };
    let relative = kind == Kind::Relative;
    let components = names
        .into_iter()
        .map(|name| match name.is_empty() && relative {
            true => Component::Up,
            false => Component::Name(name),
        })
        .collect();
    Ok((LinkPath { kind, components }, used))
}

/// Encode a path as LabVIEW's `PTH0` record, as an absolute path.
///
/// An absolute Windows path contributes its drive letter as the first
/// component. A Linux path is the same record without one: `/usr/local` is
/// `usr`, `local` (verified against LabVIEW 2026 Q3 on Linux).
pub fn encode_pth0(path: &Path) -> Result<Vec<u8>> {
    let s = path.to_string_lossy().replace('/', "\\");
    let mut parts: Vec<Vec<u8>> = Vec::new();
    for (i, comp) in s.split('\\').filter(|c| !c.is_empty()).enumerate() {
        // "C:" becomes the component "C".
        if i == 0 && comp.len() == 2 && comp.ends_with(':') {
            parts.push(comp.as_bytes()[..1].to_vec());
        } else {
            parts.push(comp.as_bytes().to_vec());
        }
    }
    if parts.is_empty() {
        bail!("cannot encode empty path");
    }
    if let Some(long) = parts.iter().find(|p| p.len() > 255) {
        bail!(
            "path component too long for PTH0: {:?}",
            String::from_utf8_lossy(long)
        );
    }
    let record = Pth {
        encoding: PathEncoding::Pth0,
        kind: PathKind::Absolute,
        components: parts,
        zero_length: false,
    };
    Ok(record.write()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PTH0 record of `kind` with `parts` as its components.
    fn record(kind: u16, parts: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&kind.to_be_bytes());
        body.extend_from_slice(&(parts.len() as u16).to_be_bytes());
        for part in parts {
            body.push(part.len() as u8);
            body.extend_from_slice(part.as_bytes());
        }
        let mut out = b"PTH0".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn a_symbolic_root_is_split_off() {
        let (path, used) = decode_pth0(&record(0, &["<vilib>", "Utility", "x.vi"])).unwrap();
        assert_eq!(path.kind, Kind::Symbolic(Root::ViLib));
        assert_eq!(path.components.len(), 2);
        assert_eq!(used, record(0, &["<vilib>", "Utility", "x.vi"]).len());
    }

    #[test]
    fn an_empty_component_of_a_relative_path_is_up() {
        let (path, _) = decode_pth0(&record(1, &["", "x.vi"])).unwrap();
        assert_eq!(path.kind, Kind::Relative);
        assert_eq!(path.components[0], Component::Up);
    }

    #[test]
    fn a_unc_path_is_kept_as_written() {
        let (path, _) = decode_pth0(&record(3, &["server", "share", "x.vi"])).unwrap();
        assert_eq!(path.kind, Kind::Other(3));
        assert_eq!(path.components[0], Component::Name("server".into()));
    }

    #[test]
    fn not_a_path_has_no_components() {
        let (path, used) = decode_pth0(&record(2, &[])).unwrap();
        assert_eq!(
            (path.kind.clone(), path.components.len(), used),
            (Kind::NotAPath, 0, 12)
        );
        assert_eq!(path.to_path_string(), "<Not A Path>");
    }

    #[test]
    fn a_kind_above_3_is_an_error() {
        assert!(decode_pth0(&record(4, &["x.vi"])).is_err());
    }

    /// Read as an absolute path with no components, it would name `/`.
    #[test]
    fn a_record_of_length_0_is_an_error() {
        assert!(decode_pth0(b"PTH0\x00\x00\x00\x00\x00\x00\x00\x00").is_err());
    }

    #[test]
    fn a_count_that_does_not_fill_the_record_is_an_error() {
        let mut short = record(0, &["C", "x.vi"]);
        short[11] = 1; // count 1, two components follow
        assert!(decode_pth0(&short).is_err());
    }

    #[test]
    fn a_record_cut_short_is_an_error() {
        let whole = record(0, &["C", "x.vi"]);
        for cut in 0..whole.len() {
            assert!(decode_pth0(&whole[..cut]).is_err(), "cut at {cut}");
        }
    }

    #[test]
    fn encoding_then_decoding_gives_the_path_back() {
        let path = if cfg!(windows) {
            r"C:\Git\x.vi"
        } else {
            "/usr/local/x.vi"
        };
        let (decoded, _) = decode_pth0(&encode_pth0(std::path::Path::new(path)).unwrap()).unwrap();
        assert_eq!(decoded.to_path_string(), path);
    }
}
