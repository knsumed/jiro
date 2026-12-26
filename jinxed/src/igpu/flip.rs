//! Two buffers for one picture: what was drawn goes to the hidden one, with
//! what that one missed while it was shown.

use crate::gfx::Rect;

#[derive(Clone, Copy, Debug)]
pub struct Buffers {
    /// Which one is shown, or will be with the next picture.
    pub shown: usize,
    /// Drawn, but in neither; and only in the one that is shown.
    pub behind: Rect,
    missed: Rect,
}

impl Buffers {
    /// The first is shown; the other has nothing of a picture as large as
    /// `all`.
    pub fn new(all: Rect) -> Buffers {
        Buffers { shown: 0, behind: Rect::EMPTY, missed: all }
    }

    /// The one to copy to now, and what; it is shown from then on.
    pub fn next(&mut self) -> (usize, Rect) {
        let new = core::mem::replace(&mut self.behind, Rect::EMPTY);
        let all = new.union(core::mem::replace(&mut self.missed, new));
        self.shown ^= 1;
        (self.shown, all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_have_all_that_was_drawn() {
        const W: i32 = 16;
        let all = Rect::new(0, 0, W, W);
        let (mut b, mut drawn, mut two) = (Buffers::new(all), [0u32; 256], [[0u32; 256]; 2]);
        for n in 1..200u32 {
            let r = Rect::new((n * 7 % 13) as i32, (n * 5 % 11) as i32, 1 + (n % 3) as i32, 1 + (n % 5) as i32);
            let each = |r: Rect| (r.y..r.bottom()).flat_map(move |y| (r.x..r.x + r.w).map(move |x| (y * W + x) as usize));
            each(r).for_each(|i| drawn[i] = n);
            b.behind = b.behind.union(r);
            // Sometimes the last one is not shown yet.
            if n % 3 != 0 {
                let was = b.shown;
                let (to, r) = b.next();
                assert_ne!(to, was);
                each(r).for_each(|i| two[to][i] = drawn[i]);
                assert_eq!(two[b.shown], drawn, "{n}");
            }
        }
    }
}
