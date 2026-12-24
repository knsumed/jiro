// play <file.wav>: plays a sound file. WAV, PCM, 8 or 16 bits, one or two
// channels, any rate (jinxed plays 16 000 samples a second: the file is
// brought to that rate).

const RATE: int = 16000;
// One second at a time.
const CHUNK: int = 16000;

fn u16(b: bytes, at: int) -> int {
    return b[at] + b[at + 1] * 256;
}

fn u32(b: bytes, at: int) -> int {
    return u16(b, at) + u16(b, at + 2) * 65536;
}

// The same 4 letters at `at`?
fn tag(b: bytes, at: int, t: text) -> bool {
    let mut i: int = 0;
    while i < 4 {
        if b[at + i] != t[i] {
            return false;
        }
        i = i + 1;
    }
    return true;
}

fn bad(why: text) {
    print("play: ");
    print(why);
    print("\n");
    exit(2);
}

// One sample of one channel, from -128 to 127.
fn value(b: bytes, at: int, bits: int) -> int {
    if bits == 8 {
        return b[at] - 128;
    }
    let hi: int = b[at + 1];
    if hi >= 128 {
        return hi - 256;
    }
    return hi;
}

fn main() {
    let path: text = args();
    if len(path) == 0 {
        print("usage: play <file.wav>\n");
        exit(2);
    }
    let size: int = file_size(path);
    if size < 0 {
        bad("file not found");
    }
    let b: bytes = alloc(size + 8);
    if read_file(path, b) != size || size < 12 || !tag(b, 0, "RIFF") || !tag(b, 8, "WAVE") {
        bad("not a WAV file");
    }
    // Find the "fmt " and "data" chunks.
    let mut at: int = 12;
    let mut channels: int = 0;
    let mut rate: int = 0;
    let mut bits: int = 0;
    let mut data: int = -1;
    let mut data_len: int = 0;
    while at + 8 <= size && data < 0 {
        let n: int = u32(b, at + 4);
        if tag(b, at, "fmt ") && n >= 16 && at + 24 <= size {
            if u16(b, at + 8) != 1 {
                bad("only plain PCM sound can be played");
            }
            channels = u16(b, at + 10);
            rate = u32(b, at + 12);
            bits = u16(b, at + 22);
        }
        if tag(b, at, "data") {
            data = at + 8;
            data_len = n;
            if data + data_len > size {
                data_len = size - data;
            }
        }
        at = at + 8 + n + n % 2;
    }
    if data < 0 || rate < 1000 || rate > 200000 || (channels != 1 && channels != 2) || (bits != 8 && bits != 16) {
        bad("unknown WAV layout (PCM, 8 or 16 bits, 1 or 2 channels)");
    }
    let frame: int = channels * bits / 8;
    let frames: int = data_len / frame;
    let out: bytes = alloc(CHUNK);
    let mut j: int = 0;
    let mut k: int = 0;
    let mut src: int = 0;
    while src < frames {
        let p: int = data + src * frame;
        let mut v: int = value(b, p, bits);
        if channels == 2 {
            v = (v + value(b, p + bits / 8, bits)) / 2;
        }
        out[k] = v + 128;
        k = k + 1;
        if k == CHUNK {
            sound(out, k);
            k = 0;
        }
        j = j + 1;
        src = j * rate / RATE;
    }
    if k > 0 && sound(out, k) < 0 {
        bad("no sound card");
    }
}
