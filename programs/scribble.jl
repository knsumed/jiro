// scribble: a window to draw in with the mouse. 1 black, 2 red, 3 white
// (eraser), c clears, q or the close button ends it. Needs the desktop.

const W: int = 320;
const H: int = 240;
const BRUSH: int = 4;
// Events from event(): kind * 2^32 + data.
const KIND: int = 4294967296;
const KEY: int = 1;
const CLICK: int = 2;
const CLOSE: int = 3;
const DRAG: int = 4;

var colour: int;
var last_x: int;
var last_y: int;

// Pixel (x, y) of px takes colour c (0xRRGGBB).
fn put(px: bytes, x: int, y: int, c: int) {
    if x < 0 || y < 0 || x >= W || y >= H {
        return;
    }
    let at: int = (y * W + x) * 4;
    px[at] = c % 256;
    px[at + 1] = c / 256 % 256;
    px[at + 2] = c / 65536 % 256;
}

fn fill(px: bytes, c: int) {
    let mut y: int = 0;
    while y < H {
        let mut x: int = 0;
        while x < W {
            put(px, x, y, c);
            x = x + 1;
        }
        y = y + 1;
    }
}

fn dot(px: bytes, x: int, y: int) {
    let mut dy: int = 0;
    while dy < BRUSH {
        let mut dx: int = 0;
        while dx < BRUSH {
            put(px, x + dx - BRUSH / 2, y + dy - BRUSH / 2, colour);
            dx = dx + 1;
        }
        dy = dy + 1;
    }
}

// Dots from the last point to (x, y), one pixel apart along the longer side.
fn line(px: bytes, x: int, y: int) {
    let dx: int = x - last_x;
    let dy: int = y - last_y;
    let mut n: int = dx;
    if n < 0 {
        n = 0 - n;
    }
    if dy > n {
        n = dy;
    }
    if 0 - dy > n {
        n = 0 - dy;
    }
    let mut i: int = 1;
    while i <= n {
        dot(px, last_x + dx * i / n, last_y + dy * i / n);
        i = i + 1;
    }
    last_x = x;
    last_y = y;
}

fn main() {
    if window(W, H, "scribble") < 0 {
        print("scribble: needs the desktop\n");
        exit(1);
    }
    let px: bytes = alloc(W * H * 4);
    fill(px, 16777215);
    colour = 0;
    draw(px);
    while true {
        let mut changed: bool = false;
        let mut e: int = event();
        while e != 0 {
            let kind: int = e / KIND;
            let data: int = e % KIND;
            if kind == CLOSE {
                exit(0);
            }
            if kind == CLICK {
                last_x = data / 65536;
                last_y = data % 65536;
                dot(px, last_x, last_y);
                changed = true;
            }
            if kind == DRAG {
                line(px, data / 65536, data % 65536);
                changed = true;
            }
            if kind == KEY {
                if data == 'q' {
                    exit(0);
                }
                if data == 'c' {
                    fill(px, 16777215);
                    changed = true;
                }
                if data == '1' {
                    colour = 0;
                }
                if data == '2' {
                    colour = 15217436;
                }
                if data == '3' {
                    colour = 16777215;
                }
            }
            e = event();
        }
        if changed {
            draw(px);
        }
        sleep(10);
    }
}
