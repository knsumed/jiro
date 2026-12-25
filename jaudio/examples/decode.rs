//! Writes the frames of a sound file as 32-bit little-endian numbers, for
//! tools/check-decoders.py. With a second argument: from that frame on.

use std::io::Write;

fn main() {
    let mut args = std::env::args().skip(1);
    let file = std::fs::read(args.next().expect("a file")).expect("it opens");
    let mut s = match jaudio::Sound::open(Box::new(file)) {
        Ok(s) => s,
        Err(e) => return eprintln!("{e:?}"),
    };
    let mut from = 0;
    if let Some(to) = args.next() {
        s.seek(to.parse().expect("a number")).expect("it seeks");
        from = s.position();
    }
    let mut out = std::io::stdout().lock();
    let (mut frames, mut n) = (Vec::new(), 0);
    while s.next(&mut frames).expect("it reads") {
        n += frames.len();
        for v in frames.drain(..).flatten() {
            out.write_all(&v.to_le_bytes()).unwrap();
        }
    }
    let cover = s.cover().map_or(0, |c| c.len());
    eprintln!("{} {} {from} {n} {:?} {cover}", s.rate, s.frames, s.tags);
}
