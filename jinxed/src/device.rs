//! A device's registers, as the drivers whose code is here reach them: the
//! real ones in jinxed, a model of the device in the tests.

pub trait Regs: Copy {
    fn r8(&self, at: u64) -> u8;
    fn w8(&self, at: u64, v: u8);
    fn r16(&self, at: u64) -> u16;
    fn w16(&self, at: u64, v: u16);
    fn r32(&self, at: u64) -> u32;
    fn w32(&self, at: u64, v: u32);

    /// Waits about `us` microseconds.
    fn delay(&self, us: u32);

    /// Waits for `done`, `us` microseconds at most: whether it came.
    fn until(&self, us: u32, mut done: impl FnMut() -> bool) -> bool {
        for _ in 0..us {
            if done() {
                return true;
            }
            self.delay(1);
        }
        done()
    }
}
