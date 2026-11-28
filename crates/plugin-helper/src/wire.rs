use std::io::{self, Read, Write};
use std::ops::Range;

pub const JSON_LIMIT: usize = 64 << 20;
pub const BULK_LIMIT: usize = 3 << 30;
pub const HEADER: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ready = 1,
    LoadError,
    Call,
    Reply,
    HostCall,
    HostReply,
    /// The app dropped the lane's shared memory; the helper unmaps it too.
    Release,
}

impl TryFrom<u8> for Kind {
    type Error = io::Error;

    fn try_from(value: u8) -> io::Result<Self> {
        match value {
            1 => Ok(Self::Ready),
            2 => Ok(Self::LoadError),
            3 => Ok(Self::Call),
            4 => Ok(Self::Reply),
            5 => Ok(Self::HostCall),
            6 => Ok(Self::HostReply),
            7 => Ok(Self::Release),
            _ => Err(invalid("unknown helper message")),
        }
    }
}

pub struct Header {
    pub kind: Kind,
    pub json: usize,
    pub bulk: usize,
}

pub fn read_header(mut from: impl Read) -> io::Result<Header> {
    let mut header = [0; HEADER];
    from.read_exact(&mut header)?;
    parse_header(header)
}

pub fn parse_header(header: [u8; HEADER]) -> io::Result<Header> {
    let [tag, a, b, c, d, e, f, g, h] = header;
    let header = Header { kind: tag.try_into()?, json: u32::from_le_bytes([a, b, c, d]) as usize, bulk: u32::from_le_bytes([e, f, g, h]) as usize };
    check_sizes(header.json, header.bulk)?;
    Ok(header)
}

pub fn read_bytes(from: impl Read, len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(io::Error::other)?;
    from.take(len as u64).read_to_end(&mut bytes)?;
    if bytes.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

/// How a call's pixel bytes are laid out: `sent` bytes from the app, then `blank` zero bytes the helper adds itself.
/// The helper returns the bytes in `returned`. A `shared` call keeps the whole buffer in the lane's shared memory
/// (the last descriptor the app attached to a message on that lane) and sends no pixels on the socket either way.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Staging {
    pub shared: bool,
    pub sent: usize,
    pub blank: usize,
    pub returned: Range<usize>,
}

impl Staging {
    pub fn total(&self) -> usize {
        self.sent + self.blank
    }

    /// The pixel bytes each side puts on the socket.
    pub fn on_socket(&self) -> [usize; 2] {
        if self.shared { [0, 0] } else { [self.sent, self.returned.len()] }
    }
}

pub const STAGING: usize = 40;

/// Writes a [`Kind::Call`]; `bulk` holds the sent bytes unless the call is shared.
pub fn write_call(mut to: impl Write, request: &[u8], bulk: &[&[u8]], staging: &Staging) -> io::Result<()> {
    let len = bulk.iter().try_fold(0usize, |total, bytes| total.checked_add(bytes.len())).ok_or_else(|| invalid("helper message is too large"))?;
    to.write_all(&call_head(request, len, staging)?)?;
    bulk.iter().try_for_each(|bytes| to.write_all(bytes))
}

/// The header, staging and request of a [`Kind::Call`] whose `bulk` sent bytes follow.
pub fn call_head(request: &[u8], bulk: usize, staging: &Staging) -> io::Result<Vec<u8>> {
    let mut frame = [0; STAGING];
    let words = [usize::from(staging.shared), staging.sent, staging.blank, staging.returned.start, staging.returned.end];
    for (at, value) in words.into_iter().enumerate() {
        frame[at * 8..at * 8 + 8].copy_from_slice(&(value as u64).to_le_bytes());
    }
    head(Kind::Call, &frame, request, bulk)
}

/// Reads the staging that follows a [`Kind::Call`] header and checks it against the call's `bulk` bytes.
pub fn read_staging(mut from: impl Read, bulk: usize) -> io::Result<Staging> {
    let mut frame = [0; STAGING];
    from.read_exact(&mut frame)?;
    let [shared, sent, blank, start, end] = std::array::from_fn(|at| {
        let word: [u8; 8] = frame[at * 8..at * 8 + 8].try_into().unwrap_or_default();
        usize::try_from(u64::from_le_bytes(word)).unwrap_or(usize::MAX)
    });
    let staging = Staging { shared: shared == 1, sent, blank, returned: start..end };
    let total = sent.checked_add(blank).filter(|&total| total <= BULK_LIMIT).ok_or_else(|| invalid("helper message is too large"))?;
    if shared > 1 || staging.on_socket()[0] != bulk {
        return Err(invalid("the call's pixels do not match its staging"));
    }
    if start > end || end > total {
        return Err(invalid("the call returns pixels outside its staged buffer"));
    }
    Ok(staging)
}

pub fn write_message(mut to: impl Write, kind: Kind, json: &[u8], bulk: &[&[u8]]) -> io::Result<()> {
    let len = bulk.iter().try_fold(0usize, |total, bytes| total.checked_add(bytes.len())).ok_or_else(|| invalid("helper message is too large"))?;
    to.write_all(&head(kind, &[], json, len)?)?;
    bulk.iter().try_for_each(|bytes| to.write_all(bytes))
}

fn head(kind: Kind, frame: &[u8], json: &[u8], bulk: usize) -> io::Result<Vec<u8>> {
    check_sizes(json.len(), bulk)?;
    let mut head = Vec::with_capacity(HEADER + frame.len() + json.len());
    head.push(kind as u8);
    head.extend_from_slice(&(json.len() as u32).to_le_bytes());
    head.extend_from_slice(&(bulk as u32).to_le_bytes());
    head.extend_from_slice(frame);
    head.extend_from_slice(json);
    Ok(head)
}

fn check_sizes(json: usize, bulk: usize) -> io::Result<()> {
    if json > JSON_LIMIT || bulk > BULK_LIMIT {
        return Err(invalid("helper message is too large"));
    }
    Ok(())
}

pub fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
