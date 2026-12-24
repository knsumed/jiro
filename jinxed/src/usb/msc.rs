//! USB disks and sticks (mass storage, bulk-only transport): each SCSI
//! command goes out in a 31-byte wrapper (CBW), its data follows, and the
//! device answers with a 13-byte status (CSW).

pub const CBW_LEN: usize = 31;
pub const CSW_LEN: usize = 13;
const CBW_SIGNATURE: u32 = 0x4342_5355;
const CSW_SIGNATURE: u32 = 0x5342_5355;
/// The only sector size jinxed takes.
pub const SECTOR: u32 = 512;

/// The wrapper of command `cdb`, tagged `tag`, moving `len` bytes, read
/// from the device if `into`.
pub fn cbw(tag: u32, len: u32, into: bool, cdb: &[u8]) -> [u8; CBW_LEN] {
    let mut b = [0u8; CBW_LEN];
    b[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
    b[4..8].copy_from_slice(&tag.to_le_bytes());
    b[8..12].copy_from_slice(&len.to_le_bytes());
    b[12] = if into { 0x80 } else { 0 };
    let n = cdb.len().min(16);
    b[14] = n as u8;
    b[15..15 + n].copy_from_slice(&cdb[..n]);
    b
}

/// What the status says of command `tag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Done, with every byte asked for moved.
    Passed,
    /// The device says it failed, or moved fewer bytes than asked.
    Failed,
    /// Not a status of this command: the device must be reset.
    Lost,
}

pub fn csw(b: &[u8], tag: u32) -> Status {
    let word = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    if b.len() < CSW_LEN || word(0) != CSW_SIGNATURE || word(4) != tag {
        return Status::Lost;
    }
    match (b[12], word(8)) {
        (0, 0) => Status::Passed,
        (0 | 1, _) => Status::Failed,
        _ => Status::Lost,
    }
}

/// The bulk endpoints of a disk, on whichever controller.
pub trait Transport {
    /// One part of a command: `Command` out, `Data` into or out of the
    /// disk's pages, or `Status` in, of `len` bytes. The bytes moved.
    fn bulk(&mut self, part: Part, into: bool, len: u32) -> Result<u32, Fault>;
    /// Starts a stalled endpoint again. False if that failed.
    fn unstall(&mut self, into: bool) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Command,
    Data,
    Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The device refused: its endpoint has to be started again.
    Stall,
    /// It did not end, or broke.
    Lost,
}

/// One command, its wrapper ready: out it goes, then `len` bytes of data,
/// `into` the PC or not, and the status, which `status` reads. A device
/// may stall the data (a sector it cannot read) or the status: the
/// endpoint is cleared and the status read (again).
pub fn transact<T: Transport>(t: &mut T, into: bool, len: u32, status: impl Fn(&T) -> Status) -> Status {
    if t.bulk(Part::Command, false, CBW_LEN as u32).is_err() {
        return Status::Lost;
    }
    let mut short = false;
    if len > 0 {
        match t.bulk(Part::Data, into, len) {
            Ok(n) => short = n != len,
            Err(Fault::Stall) if t.unstall(into) => short = true,
            Err(_) => return Status::Lost,
        }
    }
    let end = match t.bulk(Part::Status, true, CSW_LEN as u32) {
        Err(Fault::Stall) if t.unstall(true) => t.bulk(Part::Status, true, CSW_LEN as u32),
        r => r,
    };
    if end != Ok(CSW_LEN as u32) {
        return Status::Lost;
    }
    match status(t) {
        // Fewer bytes than asked: the command failed, whatever it says.
        Status::Passed if short => Status::Failed,
        s => s,
    }
}

pub const TEST_UNIT_READY: [u8; 6] = [0; 6];
pub const INQUIRY_LEN: u16 = 36;
pub const INQUIRY: [u8; 6] = [0x12, 0, 0, 0, INQUIRY_LEN as u8, 0];
pub const REQUEST_SENSE: [u8; 6] = [0x03, 0, 0, 0, 18, 0];
pub const READ_CAPACITY: [u8; 10] = [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0];
pub const SYNC_CACHE: [u8; 10] = [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0];

fn rw10(op: u8, lba: u32, n: u16) -> [u8; 10] {
    let [a, b, c, d] = lba.to_be_bytes();
    let [e, f] = n.to_be_bytes();
    [op, 0, a, b, c, d, 0, e, f, 0]
}

pub fn read10(lba: u32, n: u16) -> [u8; 10] {
    rw10(0x28, lba, n)
}

pub fn write10(lba: u32, n: u16) -> [u8; 10] {
    rw10(0x2A, lba, n)
}

/// The sectors READ CAPACITY gives: None unless they are of 512 bytes, or
/// past what a READ(10) reaches.
pub fn sectors(b: &[u8]) -> Option<u32> {
    let b = b.get(..8)?;
    let last = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let size = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
    (size == SECTOR).then_some(last)?.checked_add(1)
}

/// Whether INQUIRY says it is a disk (not a CD drive or a card reader's
/// empty slot of another kind).
pub fn is_disk(b: &[u8]) -> bool {
    b.first().is_some_and(|t| t & 0x1F == 0)
}

/// Vendor and product from INQUIRY, as "Vendor Product", in `out`: its
/// length. Bytes that are not printable ASCII become spaces.
pub fn model(b: &[u8], out: &mut [u8; 25]) -> usize {
    let field = |r: core::ops::Range<usize>| -> &[u8] {
        let f = b.get(r).unwrap_or(&[]);
        let start = f.iter().position(|&c| c != b' ').unwrap_or(f.len());
        let end = f.iter().rposition(|&c| c != b' ').map_or(start, |e| e + 1);
        &f[start..end.max(start)]
    };
    let mut n = 0;
    for part in [field(8..16), field(16..32)] {
        if part.is_empty() {
            continue;
        }
        if n > 0 {
            out[n] = b' ';
            n += 1;
        }
        for &c in part {
            out[n] = if (0x20..0x7F).contains(&c) { c } else { b' ' };
            n += 1;
        }
    }
    n
}
