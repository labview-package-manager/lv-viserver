//! The transport: opcodes, the handshake, request framing, and the
//! [`Connection`] that sends requests and pairs replies by `uID`.

use crate::flatten::*;
use crate::method::*;
use crate::path::encode_pth0;
use crate::property::*;
use crate::value::*;
use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

// Request opcodes.
pub(crate) const OP_HELLO: u32 = 0;
/// `VIAttrVector`: read or write VI properties. See [`vi_attr_read_body`].
pub(crate) const OP_VI_ATTR: u32 = 2;
pub(crate) const OP_GET_VI_REF: u32 = 3;
#[allow(dead_code)] // Call By Reference: needed once we invoke our own batch VIs.
pub(crate) const OP_CALL: u32 = 4;
/// `kTSAppDoMethodSend`
/// Derived from the `kTS*` name table in `LabVIEW.exe`, which is dense and in
/// enum order: reading it off at `0x31f9a30` gives ClientSaysHeaveno,
/// AppAttrVector, VIAttrVector, GetVIRef, Call, **AppDoMethod**, VIDoMethod,
/// ReleaseRef, ClientBye — and six independently known opcodes land on their
/// observed values in that same walk (1, 2, 3, 6, 22/23 ObjAttrVector,
/// 32/33 Ping). See `docs/vi-server-protocol.md`.
pub(crate) const OP_APP_DO_METHOD: u32 = 5;
pub(crate) const OP_VI_DO_METHOD: u32 = 6;
pub(crate) const OP_RELEASE_REF: u32 = 7;
pub(crate) const OP_BYE: u32 = 8;

// Reply opcodes. Not a fixed offset from the request: most are +10, but
// ObjAttrVector is 22->23 and Ping 32->33, so they are separate enum values.
pub(crate) const RET_HELLO: u32 = 10;
pub(crate) const RET_VI_ATTR: u32 = 12;
pub(crate) const RET_GET_VI_REF: u32 = 13;
#[allow(dead_code)]
pub(crate) const RET_CALL: u32 = 14;
pub(crate) const RET_APP_DO_METHOD: u32 = 15;
pub(crate) const RET_VI_DO_METHOD: u32 = 16;

/// The Application-class target: LabVIEW's own application instance, the one
/// serving this connection.
///
/// Not a reference anyone hands out — every `AppAttrVector` request in every
/// capture addresses the application with a literal zero at +0, so there is no
/// `Open Application Reference` step to do first. `AppDoMethod` takes the same
/// target word in the same place, which is what lets an Application method be
/// invoked with nothing but a connection.
pub(crate) const APP_REFNUM: u32 = 0;

/// The handshake payload LabVIEW's own client sends, with our own address
/// spliced in at +28. Captured rather than derived: it embeds a user name
/// ("(Nobody)" when unauthenticated) and the host address, and we have no
/// specification for the remaining fields.
///
/// **LabVIEW validates the address field.** It must be one this machine
/// actually holds; otherwise the server answers err=1379 and closes the
/// connection. Bisected against a live 2026 server: `127.0.0.1` and each of
/// this host's interface addresses handshake fine, while `0.0.0.0` and an
/// address the machine no longer holds are both rejected. So it cannot be a
/// constant — the value originally captured here was a DHCP lease, and the
/// handshake broke the moment the lease moved. Taking it from the connected
/// socket is correct for loopback and stays correct if we ever point this at
/// a LabVIEW on another host.
///
/// Bytes +32..+35 lie beyond the length declared at +4 (`0x1c` = 28) and are
/// ignored: all-zero, all-ones and two separately observed values were each
/// accepted. They are padding, so we send zeros rather than replay a capture's
/// uninitialised bytes.
pub(crate) fn hello_payload(local: Ipv4Addr) -> [u8; 36] {
    let mut p: [u8; 36] = [
        0x26, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x1c, 0x1c, 0x00, 0x00, 0x00, 0x29, 0x00, 0x00,
        0x00, 0x08, 0x00, 0x00, 0x00, b'(', b'N', b'o', b'b', b'o', b'd', b'y', b')', 0, 0, 0, 0,
        0x00, 0x00, 0x00, 0x00,
    ];
    p[28..32].copy_from_slice(&local.octets());
    p
}

/// Options word in a `GetVIRef` request, as sent by LabVIEW's client.
pub(crate) const GET_VI_REF_FLAGS: u32 = 0x8020_0000;

/// The second word of every `VIDoMethod` body. Constant 2 in every observed
/// call regardless of how many parameters follow (Save sends three, `Ctrl
/// Val.Get All` one), so it is a format tag, not an argument count.
pub(crate) const ARGS_FORMAT: u32 = 2;

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

/// An error the server itself reported, kept typed so a caller can act on the
/// code — error 1000 in particular, which says the reference has gone stale
/// rather than that the operation was wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViError {
    pub code: i32,
}

impl std::fmt::Display for ViError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VI Server returned error {}{}",
            self.code,
            describe_error(self.code)
        )
    }
}

impl std::error::Error for ViError {}

/// The server-reported code behind an error, when there is one.
pub fn error_code(e: &anyhow::Error) -> Option<i32> {
    e.downcast_ref::<ViError>().map(|v| v.code)
}

/// A message as it appears on the wire.
#[derive(Debug)]
pub struct Message {
    pub err: i32,
    pub opcode: u32,
    pub uid: u32,
    pub body: Vec<u8>,
}

/// An open VI Server connection.
pub struct Connection {
    sock: TcpStream,
    /// Request ids stride by 0x100000; the low 20 bits stay clear.
    next_uid: u32,
}

/// What a VI Server error code means, for the ones we have met.
pub(crate) fn describe_error(code: i32) -> &'static str {
    match code {
        7 => " (file not found)",
        91 => " (variant type mismatch — the value does not match the control's type)",
        1026 => " (VI reference is invalid — released, or auto-disposed by Run VI?)",
        1031 => " (connector pane does not match)",
        1032 => " (VI Server access denied)",
        1379 => " (the address claimed in the handshake is not one this machine holds)",
        42 => {
            " (generic error — a property read whose declared type the property does not have answers this)"
        }
        _ => "",
    }
}

impl Connection {
    /// How long a call may go unanswered from now on.
    pub fn set_timeout(&self, timeout: Duration) -> Result<()> {
        self.sock.set_read_timeout(Some(timeout))?;
        self.sock.set_write_timeout(Some(timeout))?;
        Ok(())
    }

    /// Connect and complete the handshake.
    pub fn connect(host: &str, port: u16, timeout: Duration) -> Result<Connection> {
        let addr = format!("{host}:{port}");
        let sock = TcpStream::connect(&addr).with_context(|| format!("connecting to {addr}"))?;
        sock.set_read_timeout(Some(timeout))?;
        sock.set_write_timeout(Some(timeout))?;
        sock.set_nodelay(true)?;

        // Our own address, which the handshake has to claim truthfully — see
        // `hello_payload`. Loopback for anything that is not IPv4.
        let local = match sock.local_addr() {
            Ok(SocketAddr::V4(a)) => *a.ip(),
            _ => Ipv4Addr::LOCALHOST,
        };

        let mut conn = Connection {
            sock,
            next_uid: 0x0010_0000,
        };
        // The hello uses a fixed id, and LabVIEW answers with an id of its own
        // choosing rather than echoing ours, so this one cannot be paired.
        conn.send(OP_HELLO, 0x0000_0006, &hello_payload(local))?;
        let reply = conn.recv()?;
        if reply.opcode != RET_HELLO {
            bail!(
                "unexpected handshake reply: opcode {} (expected {RET_HELLO}). \
                 The VI Server protocol is undocumented and may differ on this \
                 LabVIEW version.",
                reply.opcode
            );
        }
        // A rejected handshake still answers with opcode 10 and then closes the
        // socket, so without this the failure surfaces much later as a connection
        // reset on some unrelated request.
        if reply.err != 0 {
            bail!(
                "VI Server refused the handshake: error {}{}",
                reply.err,
                describe_error(reply.err)
            );
        }
        Ok(conn)
    }

    pub(crate) fn take_uid(&mut self) -> u32 {
        let uid = self.next_uid;
        self.next_uid = self.next_uid.wrapping_add(0x0010_0000);
        uid
    }

    pub(crate) fn send(&mut self, opcode: u32, uid: u32, body: &[u8]) -> Result<()> {
        let mut msg = Vec::with_capacity(16 + body.len());
        msg.extend_from_slice(&0u32.to_be_bytes()); // err, always 0 from a client
        msg.extend_from_slice(&opcode.to_be_bytes());
        msg.extend_from_slice(&uid.to_be_bytes());
        msg.extend_from_slice(&(body.len() as u32).to_be_bytes());
        msg.extend_from_slice(body);
        self.sock
            .write_all(&msg)
            .context("writing VI Server message")?;
        self.sock.flush()?;
        Ok(())
    }

    pub(crate) fn recv(&mut self) -> Result<Message> {
        let mut head = [0u8; 16];
        self.sock
            .read_exact(&mut head)
            .context("reading VI Server header")?;
        let err = i32::from_be_bytes(head[0..4].try_into().unwrap());
        let opcode = u32::from_be_bytes(head[4..8].try_into().unwrap());
        let uid = u32::from_be_bytes(head[8..12].try_into().unwrap());
        let len = u32::from_be_bytes(head[12..16].try_into().unwrap()) as usize;
        // Guard against a desynchronised stream asking us to allocate wildly.
        if len > 64 << 20 {
            bail!("implausible VI Server message length {len}; stream out of sync");
        }
        let mut body = vec![0u8; len];
        self.sock
            .read_exact(&mut body)
            .context("reading VI Server body")?;
        Ok(Message {
            err,
            opcode,
            uid,
            body,
        })
    }

    /// Send a request and wait for the reply carrying the same uID.
    pub(crate) fn request(&mut self, opcode: u32, body: &[u8], expect: u32) -> Result<Message> {
        let uid = self.take_uid();
        self.send(opcode, uid, body)?;
        loop {
            let reply = self.recv()?;
            if reply.uid != uid {
                // Another reply in flight (the protocol allows pipelining).
                continue;
            }
            if reply.err != 0 {
                return Err(ViError { code: reply.err }.into());
            }
            if reply.opcode != expect {
                bail!("expected reply opcode {expect}, got {}", reply.opcode);
            }
            return Ok(reply);
        }
    }

    /// Resolve a VI path to a reference. Loading the VI is what makes LabVIEW
    /// resolve its links, so this is where the time goes on a cold VI.
    pub fn open_vi_reference(&mut self, path: &Path) -> Result<VIRef> {
        let pth0 = encode_pth0(path)?;
        let mut body = Vec::with_capacity(pth0.len() + 20);
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&GET_VI_REF_FLAGS.to_be_bytes());
        body.extend_from_slice(&(pth0.len() as u32).to_be_bytes());
        body.extend_from_slice(&pth0);
        body.extend_from_slice(&[0u8; 8]); // trailing options; zero as observed

        let reply = self.request(OP_GET_VI_REF, &body, RET_GET_VI_REF)?;
        if reply.body.len() < 4 {
            bail!("GetVIRef reply too short ({} bytes)", reply.body.len());
        }
        let refnum = u32::from_be_bytes(reply.body[0..4].try_into().unwrap());
        Ok(VIRef(refnum))
    }

    /// Call a VI by reference, passing pre-flattened arguments.
    ///
    /// Arguments are LabVIEW flattened data matching the target VI's connector
    /// pane, so they are the caller's business — this only frames them. That is
    /// exactly why we call our own VIs: their panes are ours to define, so the
    /// bytes stay under our control instead of tracking someone else's.
    #[allow(dead_code)]
    pub fn call(&mut self, vi: VIRef, args: &[u8]) -> Result<Vec<u8>> {
        let mut body = Vec::with_capacity(args.len() + 4);
        body.extend_from_slice(&vi.0.to_be_bytes());
        body.extend_from_slice(args);
        let reply = self.request(OP_CALL, &body, RET_CALL)?;
        Ok(reply.body)
    }

    /// Invoke a VI-class method.
    ///
    /// Body layout, confirmed against LabVIEW's logged `viRef=`/`meth=` fields:
    /// `+0 refnum | +4 format tag (2) | +8 method id | +12 flattened arguments`.
    pub fn invoke<M: Method>(&mut self, vi: VIRef, method: &M) -> Result<M::Output> {
        let args = method.encode_args()?;
        let mut body = Vec::with_capacity(12 + args.len());
        body.extend_from_slice(&vi.0.to_be_bytes());
        body.extend_from_slice(&ARGS_FORMAT.to_be_bytes());
        body.extend_from_slice(&M::ID.to_be_bytes());
        body.extend_from_slice(&args);
        let reply = self
            .request(OP_VI_DO_METHOD, &body, RET_VI_DO_METHOD)
            .with_context(|| format!("invoking {} on {vi}", M::NAME))?;
        method.decode_reply(&reply.body)
    }

    /// Run a VI and wait for it to finish, keeping the reference alive so its
    /// front panel can still be read afterwards. Remember the read timeout
    /// must cover the VI's runtime. See [`RunVi`] for the other combinations.
    pub fn run_vi(&mut self, vi: VIRef) -> Result<()> {
        self.invoke(
            vi,
            &RunVi {
                wait_until_done: true,
                auto_dispose_ref: false,
            },
        )
    }

    /// Start a VI and return as soon as LabVIEW acknowledges the request,
    /// leaving it running. The reference is kept (auto dispose off), which is
    /// what makes the front panel readable while it works — `ctrl_val_get`
    /// against a still-running VI is how progress gets out of a long job
    /// without the caller blocking for the whole runtime.
    ///
    /// Only the `Wait until done` byte differs from [`Connection::run_vi`];
    /// everything else is the same captured invocation.
    ///
    /// Two consequences worth knowing. The read timeout no longer has to cover
    /// the VI's runtime, only a round trip. And nothing here reports completion
    /// — the VI needs a front-panel flag of its own for that, since a running
    /// VI answers polls exactly as a finished one does.
    pub fn run_vi_async(&mut self, vi: VIRef) -> Result<()> {
        self.invoke(
            vi,
            &RunVi {
                wait_until_done: false,
                auto_dispose_ref: false,
            },
        )
    }

    /// Save a VI to a path — an ordinary in-place save. See [`SaveInstrument`].
    pub fn save_instrument(&mut self, vi: VIRef, path: &Path) -> Result<()> {
        self.invoke(vi, &SaveInstrument { path })
    }

    /// Write a front-panel control by label. See [`CtrlValSet`].
    pub fn ctrl_val_set(&mut self, vi: VIRef, control: &str, value: LvValue) -> Result<()> {
        self.invoke(vi, &CtrlValSet { control, value })
    }

    /// Read one half of a front panel: the controls when `controls` is true,
    /// the indicators when it is false. See [`CtrlValGetAll`] — the method's
    /// name promises more than it delivers.
    pub fn ctrl_val_get_all(
        &mut self,
        vi: VIRef,
        controls: bool,
    ) -> Result<Vec<(String, LvValue)>> {
        self.invoke(vi, &CtrlValGetAll { controls })
    }

    /// Read a whole front panel — controls *and* indicators, in that order.
    ///
    /// Two calls, because `Ctrl Val.Get All` selects one half at a time. Labels
    /// are unique within a panel, so the two halves cannot collide.
    pub fn ctrl_val_get_panel(&mut self, vi: VIRef) -> Result<Vec<(String, LvValue)>> {
        let mut out = self.ctrl_val_get_all(vi, true)?;
        out.extend(self.ctrl_val_get_all(vi, false)?);
        Ok(out)
    }

    /// Read one front-panel object by label. See [`CtrlValGet`].
    pub fn ctrl_val_get(&mut self, vi: VIRef, control: &str) -> Result<LvValue> {
        self.invoke(vi, &CtrlValGet { control })
    }

    /// A VI's `Execution:State`: `Bad` for a VI that cannot run. Opening a
    /// reference succeeds for a broken VI too, so this is what tells them apart.
    pub fn exec_state(&mut self, vi: VIRef) -> Result<ExecState> {
        let body = vi_attr_read_body(vi, &[(PROP_EXEC_STATE, Some(enum_desc(TD_ENUM_U32)))]);
        let reply = self
            .request(OP_VI_ATTR, &body, RET_VI_ATTR)
            .with_context(|| format!("reading Execution:State of {vi}"))?;
        let values = decode_vi_attr_reply(&reply.body, &[PROP_EXEC_STATE])?;
        let value = values
            .into_iter()
            .next()
            .flatten()
            .context("Execution:State came back with no value")?;
        Ok(ExecState::from(unsigned_of(&value)?))
    }

    /// Invoke a parameterless Application-class method by raw id.
    ///
    /// `AppDoMethod` differs from `VIDoMethod` in two ways, both established
    /// by sweeping one method with a known id against a live server:
    ///
    /// * **No format tag.** The body is `+0 target | +4 method id | +8 args`,
    ///   where `VIDoMethod` carries the constant 2 between the two. Sending
    ///   the VI layout makes LabVIEW read the tag as the selector and answer
    ///   1036 for every id, which is what "the ids must be wrong" looks like.
    /// * **The target is [`APP_REFNUM`]** — a literal zero, no reference to
    ///   open first, as in every captured `AppAttrVector`.
    ///
    /// This is a diagnostic, not a way to get work done: the methods lvpm
    /// actually wants (`Palettes:Refresh` 0x861, `Menus:Refresh` 0x981) come
    /// back **1032, VI Server access denied**, because NI marks them as not
    /// remotely accessible and a TCP client is remote. They have to be reached
    /// through a VI running inside LabVIEW instead; see `refresh.rs`. What the
    /// probe is for is telling those apart on a new release — 1036 means the
    /// id is gone, 1032 means the id is right and the door is shut.
    pub fn invoke_app_id(&mut self, id: u32) -> Result<()> {
        let args = method_args(&[], None);
        let mut body = Vec::with_capacity(8 + args.len());
        body.extend_from_slice(&APP_REFNUM.to_be_bytes());
        body.extend_from_slice(&id.to_be_bytes());
        body.extend_from_slice(&args);
        self.request(OP_APP_DO_METHOD, &body, RET_APP_DO_METHOD)
            .with_context(|| format!("invoking Application method {id} ({id:#x})"))?;
        Ok(())
    }

    /// Release a reference. LabVIEW sends no reply, so this must not wait.
    /// The reference itself travels in the uID field rather than the body.
    pub fn release(&mut self, vi: VIRef) -> Result<()> {
        self.send(OP_RELEASE_REF, vi.0, &[])
    }

    /// Say goodbye. Best-effort: a failure here cannot affect work already done.
    pub fn close(mut self) {
        let _ = self.send(OP_BYE, 0, &[]);
    }
}

/// A VI reference granted by LabVIEW.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VIRef(pub u32);

impl std::fmt::Display for VIRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}
