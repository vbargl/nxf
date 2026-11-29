//! What the client of a person and `nxf serve` of the user `nxf` say to each
//! other over the socket: frames of one type byte, a length and the payload.

use std::io::{self, Read, Write};

/// The version of this talk. A server and a client that differ in it refuse each other.
pub const PROTOCOL: u32 = 1;
/// The most a frame may carry. A frame beyond it is a broken peer.
const LIMIT: usize = 1 << 20;
/// How many bytes one read of a program's output or of the keyboard takes.
pub const CHUNK: usize = 8192;

/// One thing that is said.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// Client first: the request, as JSON.
    Hello(String),
    /// Client: what the person types, or what a script pipes in.
    Input(Vec<u8>),
    /// Client: nothing more is typed.
    InputEnd,
    /// Client: the terminal has this many rows and columns now.
    Resize(u16, u16),
    /// Server: what the task prints; with a terminal, all of it.
    Output(Vec<u8>),
    /// Server: what the task prints to standard error, when there is no terminal.
    Error(Vec<u8>),
    /// Server: the task ended with this status.
    Exit(i32),
    /// Server: the task was not started, and why.
    Refused(String),
}

const HELLO: u8 = b'H';
const INPUT: u8 = b'I';
const INPUT_END: u8 = b'E';
const RESIZE: u8 = b'R';
const OUTPUT: u8 = b'O';
const ERROR: u8 = b'e';
const EXIT: u8 = b'X';
const REFUSED: u8 = b'F';

impl Frame {
    /// The bytes of the frame, to be written in one call.
    pub fn encode(&self) -> Vec<u8> {
        let (kind, payload): (u8, Vec<u8>) = match self {
            Frame::Hello(json) => (HELLO, json.clone().into_bytes()),
            Frame::Input(bytes) => (INPUT, bytes.clone()),
            Frame::InputEnd => (INPUT_END, Vec::new()),
            Frame::Resize(rows, columns) => {
                let mut size = rows.to_be_bytes().to_vec();
                size.extend(columns.to_be_bytes());
                (RESIZE, size)
            }
            Frame::Output(bytes) => (OUTPUT, bytes.clone()),
            Frame::Error(bytes) => (ERROR, bytes.clone()),
            Frame::Exit(status) => (EXIT, status.to_be_bytes().to_vec()),
            Frame::Refused(why) => (REFUSED, why.clone().into_bytes()),
        };
        let mut bytes = vec![kind];
        bytes.extend((payload.len() as u32).to_be_bytes());
        bytes.extend(payload);
        bytes
    }

    fn decode(kind: u8, payload: &[u8]) -> Result<Frame, String> {
        let text = || String::from_utf8_lossy(payload).into_owned();
        Ok(match kind {
            HELLO => Frame::Hello(text()),
            INPUT => Frame::Input(payload.to_vec()),
            INPUT_END => Frame::InputEnd,
            RESIZE => match payload {
                [r0, r1, c0, c1] => Frame::Resize(
                    u16::from_be_bytes([*r0, *r1]),
                    u16::from_be_bytes([*c0, *c1]),
                ),
                _ => return Err("a resize of the wrong size".to_string()),
            },
            OUTPUT => Frame::Output(payload.to_vec()),
            ERROR => Frame::Error(payload.to_vec()),
            EXIT => match <[u8; 4]>::try_from(payload) {
                Ok(status) => Frame::Exit(i32::from_be_bytes(status)),
                Err(_) => return Err("an exit status of the wrong size".to_string()),
            },
            REFUSED => Frame::Refused(text()),
            other => return Err(format!("an unknown frame {other:#x}")),
        })
    }
}

/// Writes a frame whole.
pub fn send(to: &mut impl Write, frame: &Frame) -> io::Result<()> {
    to.write_all(&frame.encode())?;
    to.flush()
}

/// What has arrived and is not yet a whole frame. A read takes what the
/// socket has, so a poll loop never waits for the rest of a frame.
#[derive(Default)]
pub struct Decoder {
    held: Vec<u8>,
}

impl Decoder {
    /// Reads once. Returns whether the peer has closed the connection.
    pub fn feed(&mut self, from: &mut impl Read) -> io::Result<bool> {
        let mut chunk = [0; CHUNK];
        loop {
            return match from.read(&mut chunk) {
                Ok(0) => Ok(true),
                Ok(count) => {
                    self.held.extend_from_slice(&chunk[..count]);
                    Ok(false)
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => Err(err),
            };
        }
    }

    /// The next whole frame, when there is one.
    pub fn frame(&mut self) -> Result<Option<Frame>, String> {
        let Some(header) = self.held.get(..5) else {
            return Ok(None);
        };
        let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if length > LIMIT {
            return Err(format!("a frame of {length} bytes"));
        }
        if self.held.len() < 5 + length {
            return Ok(None);
        }
        let frame = Frame::decode(self.held[0], &self.held[5..5 + length])?;
        self.held.drain(..5 + length);
        Ok(Some(frame))
    }
}

/// What the client asks for, as the first frame says it.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    /// The command line after `nxf`: tasks and flags.
    pub args: Vec<String>,
    /// Whether the client has a terminal on standard output.
    pub terminal: bool,
    pub rows: u16,
    pub columns: u16,
    /// The few variables of the client that decide how the output looks.
    pub env: Vec<(String, String)>,
}

impl Request {
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "protocol": PROTOCOL,
            "args": self.args,
            "terminal": self.terminal,
            "rows": self.rows,
            "columns": self.columns,
            "env": self.env.iter().cloned().collect::<std::collections::BTreeMap<_, _>>(),
        })
        .to_string()
    }

    pub fn parse(json: &str) -> Result<Request, String> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|err| format!("The request is no JSON: {err}"))?;
        let protocol = value["protocol"].as_u64().unwrap_or(0);
        if protocol != u64::from(PROTOCOL) {
            return Err(format!(
                "This nxf talks protocol {PROTOCOL} and the server talks {protocol}\nSwitch the machine to the same version of nxf."
            ));
        }
        let text = |value: &serde_json::Value| value.as_str().map(str::to_string);
        let size = |name: &str| value[name].as_u64().unwrap_or(0).min(u64::from(u16::MAX)) as u16;
        Ok(Request {
            args: value["args"]
                .as_array()
                .map(|args| args.iter().filter_map(text).collect())
                .unwrap_or_default(),
            terminal: value["terminal"].as_bool().unwrap_or(false),
            rows: size("rows"),
            columns: size("columns"),
            env: value["env"]
                .as_object()
                .map(|vars| {
                    vars.iter()
                        .filter_map(|(name, value)| Some((name.clone(), text(value)?)))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}
