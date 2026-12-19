# lv-viserver

A minimal Rust client for LabVIEW's VI Server TCP protocol. It connects to a
running LabVIEW on a port, opens a VI by path, and calls a small set of
VI-class methods: Run VI, Save:Instrument, Ctrl Val.Set, Ctrl Val.Get and
Ctrl Val.Get All. It also reads VI properties such as `Execution:State`.
Values cross the wire as LabVIEW's flattened data: scalars, strings, paths,
n-dimensional arrays, and variants with named attributes.

```rust
use lv_viserver::Connection;
use std::{path::Path, time::Duration};

let mut conn = Connection::connect("127.0.0.1", 3363, Duration::from_secs(30))?;
let vi = conn.open_vi_reference(Path::new(r"C:\work\Add.vi"))?;
println!("{:?}", conn.exec_state(vi)?);
conn.release(vi)?;
conn.close();
```

NI does not document the wire format. It was reconstructed from LabVIEW's own
server log and from loopback captures of LabVIEW's own client, and every
encoding is pinned byte for byte to such a capture in the unit tests. Method
and property ids have no compatibility promise from NI, so re-check them for
each new LabVIEW release. The format, and how it was worked out, is documented
in lvpm's
[`docs/vi-server-protocol.md`](https://github.com/labview-package-manager/lvpm/blob/main/docs/vi-server-protocol.md).

Paths are read and written as `PTH0` records through
[lv-file-format](https://github.com/labview-package-manager/lv-file-format).

This crate only speaks the protocol. Finding which LabVIEW to talk to, which
port its `LabVIEW.ini` names, and starting it is up to the caller.
[lvpm](https://github.com/labview-package-manager/lvpm) does that in
`lvpm-core`.

## Use

The crate is not on crates.io. Depend on it by git, pinned to a commit:

```toml
lv-viserver = { git = "https://github.com/labview-package-manager/lv-viserver", rev = "<commit>" }
```

## License

MIT or Apache-2.0, at your option.
