//! HID report descriptors (USB HID 1.11, 6.2.2): what each bit of an input
//! device's reports is, whatever bus it is on. The descriptor is a small program the device gives:
//! `Layout::read` runs it once and keeps a table of fields; reports are
//! then read with the table. All of it comes from the device, so nothing
//! of it is believed: a field past the end of a report has no value.

/// Fields kept of one interface; those past it are left out.
pub const MAX_FIELDS: usize = 96;
/// Usage ranges the fields share.
const MAX_RANGES: usize = 192;
/// Report ids of one interface.
pub const MAX_IDS: usize = 16;
/// Collections (and `Push`es) inside one another.
const DEEP: usize = 8;
/// Bits a report may have (as many as one 1024-byte transfer holds).
const MAX_BITS: u32 = 8 * 1024;

/// What a field's bits mean: one value for each usage, or (`array`) the
/// usages that are on now, by number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// Sent by the device, else to it: LEDs, or (`feature`) its settings.
    pub input: bool,
    pub feature: bool,
    pub array: bool,
    pub relative: bool,
    pub id: u8,
    /// Bits of one value, 1 to 32, and how many values.
    pub bits: u8,
    pub count: u16,
    /// Where the first one is, after the id byte.
    pub at: u16,
    /// What the interface's part it is in is for (keyboard, mouse...).
    pub app: u32,
    /// Which finger of a digitizer it is of, from 1; 0 for none.
    pub part: u8,
    pub min: i32,
    pub max: i32,
    /// How long `min` to `max` is, in hundredths of a mm; 0 if not told.
    pub size: u16,
    first: u8,
    ranges: u8,
}

const NO_FIELD: Field = Field {
    input: false, feature: false, array: false, relative: false, id: 0, bits: 0, count: 0, at: 0, app: 0, part: 0, min: 0, max: 0, size: 0, first: 0, ranges: 0,
};

/// A digitizer's finger: a collection for each.
const FINGER: u32 = 0xD_0022;

/// Which way a report goes: the places in `Size::bits`.
const INPUT: usize = 0;
const OUTPUT: usize = 1;
const FEATURE: usize = 2;

/// The bits of one report id so far, each way.
#[derive(Clone, Copy)]
struct Size {
    id: u8,
    used: bool,
    bits: [u32; 3],
}

/// All zeros when new, so that tables of them cost nothing in jinxed's image.
#[derive(Clone, Copy)]
pub struct Layout {
    fields: [Field; MAX_FIELDS],
    n: usize,
    ranges: [(u32, u32); MAX_RANGES],
    n_ranges: usize,
    sizes: [Size; MAX_IDS],
    /// Reports start with their id.
    ids: bool,
}

/// What `Global` items set.
#[derive(Clone, Copy, Default)]
struct Global {
    page: u32,
    min: i32,
    max: i32,
    max_raw: u32,
    /// The same range in `unit`s, times ten to the `exponent`.
    physical: (i32, i32),
    unit: u32,
    exponent: u8,
    size: u32,
    count: u32,
    id: u8,
}

impl Default for Layout {
    fn default() -> Self {
        Self::new()
    }
}

/// The physical range `g` tells of, in hundredths of a mm; 0 if it is no
/// length.
fn length(g: &Global) -> u16 {
    // Centimeters or inches, and nothing else.
    let unit = match g.unit {
        0x11 => 1000i128,
        0x13 => 2540,
        _ => return 0,
    };
    // Four bits with a sign.
    let ten = 10i128.pow((g.exponent as i32 & 0xF ^ 8).abs_diff(8).min(8));
    let long = (g.physical.1 as i128 - g.physical.0 as i128) * unit;
    (if g.exponent & 8 != 0 { long / ten } else { long * ten }).clamp(0, u16::MAX as i128) as u16
}

impl Layout {
    pub const fn new() -> Layout {
        Layout {
            fields: [NO_FIELD; MAX_FIELDS],
            n: 0,
            ranges: [(0, 0); MAX_RANGES],
            n_ranges: 0,
            sizes: [Size { id: 0, used: false, bits: [0; 3] }; MAX_IDS],
            ids: false,
        }
    }

    /// Reads descriptor `d` (in place: a layout is too large for the
    /// stack). False if it has no field jinxed can use.
    pub fn read(&mut self, d: &[u8]) -> bool {
        (self.n, self.n_ranges, self.ids) = (0, 0, false);
        self.sizes = [Size { id: 0, used: false, bits: [0; 3] }; MAX_IDS];
        let mut g = Global::default();
        let mut saved = [Global::default(); DEEP];
        let mut n_saved = 0;
        // The application, and the finger, each open collection is in.
        let mut apps = [(0u32, 0u8); DEEP];
        let mut fingers = 0u8;
        let mut depth = 0usize;
        // Local items: the usages of the next field, from `first` on.
        let mut first = 0;
        let mut low = None;
        let mut at = 0;
        while let Some(&b) = d.get(at) {
            at += 1;
            if b == 0xFE {
                // A long item: its length, its tag, its data. None is known.
                at += 2 + d.get(at).copied().unwrap_or(0) as usize;
                continue;
            }
            let len = [0, 1, 2, 4][b as usize & 3];
            let Some(data) = d.get(at..at + len) else { break };
            at += len;
            let raw = data.iter().rev().fold(0u32, |v, &b| v << 8 | b as u32);
            let signed = match len {
                1 => raw as u8 as i8 as i32,
                2 => raw as u16 as i16 as i32,
                _ => raw as i32,
            };
            // A usage of 4 bytes has its page with it.
            let usage = if len == 4 { raw } else { g.page << 16 | raw };
            match b & 0xFC {
                0x04 => g.page = raw & 0xFFFF,
                0x14 => g.min = signed,
                0x24 => (g.max, g.max_raw) = (signed, raw),
                0x34 => g.physical.0 = signed,
                0x44 => g.physical.1 = signed,
                0x54 => g.exponent = raw as u8,
                0x64 => g.unit = raw,
                0x74 => g.size = raw,
                0x94 => g.count = raw,
                0x84 => {
                    g.id = raw as u8;
                    self.ids = true;
                }
                0xA4 if n_saved < DEEP => {
                    saved[n_saved] = g;
                    n_saved += 1;
                }
                0xB4 if n_saved > 0 => {
                    n_saved -= 1;
                    g = saved[n_saved];
                }
                0x08 => self.range(first, usage, usage),
                0x18 => low = Some(usage),
                0x28 => {
                    if let Some(l) = low.take().filter(|&l| l <= usage && l >> 16 == usage >> 16) {
                        self.range(first, l, usage);
                    }
                }
                // A collection: an application's usage is what it is for.
                0xA0 => {
                    let (mut app, mut part) = apps[depth.min(DEEP - 1)];
                    match self.ranges.get(first).filter(|_| self.n_ranges > first) {
                        Some(r) if raw == 1 => (app, part) = (r.0, 0),
                        Some(&(FINGER, _)) => {
                            fingers = fingers.saturating_add(1);
                            part = fingers;
                        }
                        _ => {}
                    }
                    depth += 1;
                    if let Some(a) = apps.get_mut(depth) {
                        *a = (app, part);
                    }
                }
                0xC0 => depth = depth.saturating_sub(1),
                0x80 => self.field(INPUT, raw, g, apps[depth.min(DEEP - 1)], first),
                0x90 => self.field(OUTPUT, raw, g, apps[depth.min(DEEP - 1)], first),
                0xB0 => self.field(FEATURE, raw, g, apps[depth.min(DEEP - 1)], first),
                _ => {}
            }
            // A main item ends the local ones.
            if b & 0x0C == 0 {
                // The usages of what was not kept make room for others.
                self.n_ranges = self.fields().last().map_or(0, |f| f.first as usize + f.ranges as usize);
                (first, low) = (self.n_ranges, None);
            }
        }
        self.n > 0
    }

    /// Usages `from` to `to`, for the field whose ranges start at `first`.
    fn range(&mut self, first: usize, from: u32, to: u32) {
        if let Some(last) = self.ranges[first..self.n_ranges].last_mut() {
            // Usages listed one by one are often a range.
            if last.1.wrapping_add(1) == from && last.0 >> 16 == to >> 16 {
                last.1 = to;
                return;
            }
        }
        if self.n_ranges < MAX_RANGES {
            self.ranges[self.n_ranges] = (from, to);
            self.n_ranges += 1;
        }
    }

    /// An Input, Output or Feature item (`way`), `flags`, in application
    /// `app` and finger `part`.
    fn field(&mut self, way: usize, flags: u32, g: Global, (app, part): (u32, u8), first: usize) {
        let place = self.sizes.iter().position(|s| s.used && s.id == g.id).or_else(|| self.sizes.iter().position(|s| !s.used));
        let Some(size) = place.map(|i| &mut self.sizes[i]) else { return };
        (size.used, size.id) = (true, g.id);
        let bits = &mut size.bits[way];
        let at = *bits;
        let Some(end) = g.size.checked_mul(g.count).and_then(|n| n.checked_add(at)).filter(|&e| e <= MAX_BITS) else {
            // Past what a transfer holds: nothing after it has a place.
            *bits = MAX_BITS;
            return;
        };
        *bits = end;
        let ranges = self.n_ranges - first;
        // Constant (padding), with no usage or the maker's own, or too wide.
        let own = self.ranges[first..self.n_ranges].iter().all(|r| r.0 >> 16 >= 0xFF00);
        if own || flags & 1 != 0 || g.count == 0 || !(1..=32).contains(&g.size) || self.n == MAX_FIELDS {
            return;
        }
        // Some give an unsigned maximum in as many bytes as it takes, which
        // reads as negative.
        let max = if g.min >= 0 && g.max < 0 { g.max_raw.min(i32::MAX as u32) as i32 } else { g.max };
        self.fields[self.n] = Field {
            input: way == INPUT,
            feature: way == FEATURE,
            array: flags & 2 == 0,
            relative: flags & 4 != 0,
            id: g.id,
            bits: g.size as u8,
            count: g.count as u16,
            at: at as u16,
            app,
            part,
            min: g.min,
            max,
            size: length(&g),
            first: first as u8,
            ranges: ranges as u8,
        };
        self.n += 1;
    }

    pub fn fields(&self) -> &[Field] {
        &self.fields[..self.n]
    }

    /// The `i`-th usage of field `f`. A variable field with fewer usages
    /// than values gives its last one to the rest.
    pub fn usage(&self, f: &Field, i: u32) -> Option<u32> {
        let ranges = self.ranges.get(f.first as usize..f.first as usize + f.ranges as usize)?;
        let mut left = i;
        for &(from, to) in ranges {
            if left <= to - from {
                return Some(from + left);
            }
            left -= to - from + 1;
        }
        ranges.last().map(|r| r.1).filter(|_| !f.array)
    }

    /// Where usage `u` is in input field `f`, if it has a value of its own.
    pub fn index(&self, f: &Field, u: u32) -> Option<u32> {
        let mut i = 0u32;
        for &(from, to) in self.ranges.get(f.first as usize..f.first as usize + f.ranges as usize)? {
            if (from..=to).contains(&u) {
                return Some(i + (u - from)).filter(|&i| !f.array && i < f.count as u32);
            }
            i = i.checked_add(to - from + 1)?;
        }
        None
    }

    /// Splits a report into its id (0 when the interface has none) and the
    /// rest.
    pub fn split<'a>(&self, report: &'a [u8]) -> Option<(u8, &'a [u8])> {
        if self.ids {
            report.split_first().map(|(id, rest)| (*id, rest))
        } else {
            Some((0, report))
        }
    }

    /// Bytes of the longest report, its id too; `input` or output ones.
    pub fn longest(&self, input: bool) -> usize {
        let bits = self.sizes.iter().map(|s| s.bits[if input { INPUT } else { OUTPUT }]).max().unwrap_or(0);
        bits.div_ceil(8) as usize + self.ids as usize
    }

    /// Bytes of the report field `f` is in, its id too.
    pub fn len_of(&self, f: &Field) -> usize {
        let way = if f.input { INPUT } else { OUTPUT + f.feature as usize };
        let bits = self.sizes.iter().find(|s| s.used && s.id == f.id).map_or(0, |s| s.bits[way]);
        bits.div_ceil(8) as usize + self.ids as usize
    }

    /// Reports start with their id.
    pub fn has_ids(&self) -> bool {
        self.ids
    }

    /// The place of report `id`, from 0, below `MAX_IDS`.
    pub fn place(&self, id: u8) -> Option<usize> {
        self.sizes.iter().position(|s| s.used && s.id == id)
    }
}

impl Field {
    /// The `i`-th value of the field in `data` (a report after its id);
    /// None past its end.
    pub fn value(&self, data: &[u8], i: u32) -> Option<i32> {
        if i >= self.count as u32 {
            return None;
        }
        let bits = self.bits as usize;
        let from = self.at as usize + i as usize * bits;
        let (first, last) = (from / 8, (from + bits - 1) / 8);
        let bytes = data.get(first..=last)?;
        let v = bytes.iter().rev().fold(0u64, |v, &b| v << 8 | b as u64) >> (from % 8);
        let v = (v & ((1u64 << bits) - 1)) as u32;
        let signed = self.min < 0 && bits < 32 && v >> (bits - 1) != 0;
        Some(if signed { (v | !0 << bits) as i32 } else { v as i32 })
    }

    /// Puts `v` as the `i`-th value in `data` (all zeros there), for a
    /// report to the device.
    pub fn put(&self, data: &mut [u8], i: u32, v: u32) {
        for k in (0..self.bits as usize).filter(|&k| i < self.count as u32 && v >> k & 1 != 0) {
            let bit = self.at as usize + i as usize * self.bits as usize + k;
            if let Some(b) = data.get_mut(bit / 8) {
                *b |= 1 << (bit % 8);
            }
        }
    }

    /// `v` where 0 is the field's least and 0xFFFF its most.
    pub fn scaled(&self, v: i32) -> u16 {
        let (min, max) = (self.min as i64, self.max as i64);
        if max <= min {
            return 0;
        }
        ((v as i64).clamp(min, max) - min).wrapping_mul(0xFFFF).div_euclid(max - min) as u16
    }
}

#[cfg(test)]
mod tests;
