//! The input interfaces of a device on an xHCI controller: an interrupt
//! endpoint each, and endpoint 0 for a keyboard's lights.

use jinxed::usb::hid::{Interface, MAX_INTERFACES};

use super::*;

/// Where each interface's reports go in the device's page, and the last
/// bytes of that, for its lights.
const PART: u64 = PAGE / MAX_INTERFACES as u64;
const LIGHTS_AT: u64 = PART - 16;

impl Xhci {
    /// The interfaces `all` of the device in `slot`, just configured: the
    /// highest context index of their endpoints, if some work.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn inputs(
        &mut self,
        frames: &mut FrameAllocator,
        at: At,
        slot: u32,
        input: u64,
        ep0: &mut Ring,
        buf: u64,
        all: &[Option<Interface>; MAX_INTERFACES],
        found: &mut Found,
    ) -> Option<u32> {
        self.state.spent = 0;
        let who = input::who(buf, &mut |packet, data| Bus::ask(self, ep0, slot, packet, data));
        let c = self.ctx;
        let (mut last, mut what) = (1, What::default());
        for (k, i) in all.iter().flatten().enumerate() {
            let (num, mps, iv) = i.endpoint;
            // Its page is read to the last byte before the first report.
            let Some(free) = self.devices.iter().position(|d| d.is_none()) else { break };
            let Some((n, w)) = input::describe(i, who, buf, &mut |packet, data| Bus::ask(self, ep0, slot, packet, data)) else { continue };
            let dci = num as u32 * 2 + 1;
            let ring = self.state.page_for(frames, slot).map(|m| unsafe { Ring::new(m as *mut Trb, m) });
            last = last.max(dci);
            let on = ring.as_ref().is_some_and(|ring| {
                unsafe {
                    core::ptr::write_bytes(input as *mut u8, 0, PAGE as usize);
                    let w = |o: u64, v: u32| write_volatile((input + o) as *mut u32, v);
                    w(4, 1 | 1 << dci);
                    w(c, at.route | at.speed << 20 | last << 27);
                    w(c + 4, at.root << 16);
                    w(c + 8, at.tt.0 as u32 | (at.tt.1 as u32) << 8);
                    let e = c * (dci as u64 + 1);
                    w(e, interval(at.speed, iv) << 16);
                    w(e + 4, 3 << 1 | 7 << 3 | mps << 16);
                    w(e + 8, ring.phys() as u32 | 1);
                    w(e + 12, (ring.phys() >> 32) as u32);
                    w(e + 16, mps | mps << 16);
                }
                self.command(Trb::new(ring::TYPE_CONFIGURE_ENDPOINT, input, 0, slot << 24)).is_some()
            });
            let (Some(ring), true) = (ring, on) else {
                input::detach(n, sched::now_ms());
                continue;
            };
            what = What { keys: what.keys || w.keys, pointer: what.pointer || w.pointer, pad: what.pad || w.pad };
            let len = input::room(n, mps, LIGHTS_AT as u32);
            let buf = buf + k as u64 * PART;
            self.devices[free] = Some(Device { input: n, number: i.number, slot, dci, ring, buf, len, in_flight: usb::InFlight::default(), ep0: None });
        }
        found.slow |= self.state.tired();
        found.input(what);
        self.devices.iter().flatten().any(|d| d.slot == slot).then_some(last)
    }

    /// Tells each keyboard which of its lights are on, if that changed. One
    /// that does not answer is not told again.
    pub(super) fn show_lights(&mut self) {
        for k in 0..MAX_DEVICES {
            let Some((d, (id, bytes, len))) = self.devices[k].as_ref().and_then(|d| Some((d, input::lights(d.input)?))) else { continue };
            let (slot, number, buf) = (d.slot, d.number, d.buf + LIGHTS_AT);
            let mut ep0 = None;
            let first = self.devices.iter().position(|d| d.as_ref().is_some_and(|d| d.slot == slot && d.ep0.is_some()));
            if let Some(d) = first.and_then(|f| self.devices[f].as_mut()) {
                ep0 = d.ep0.take();
            }
            // One with sound: the sound card has it.
            let sound = self.audio.iter().position(|a| a.as_ref().is_some_and(|a| a.slot == slot));
            if let Some(a) = sound.and_then(|s| self.audio[s].as_mut()) {
                ep0 = a.ep0.take();
            }
            let Some(mut ring) = ep0 else { continue };
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, len) };
            self.state.hot = true;
            let ok = self.control(&mut ring, slot, setup(0x21, 9, 2 << 8 | id as u16, number as u16, len as u16), Some((buf, len as u16)));
            self.state.hot = false;
            if let Some(a) = sound.and_then(|s| self.audio[s].as_mut()) {
                a.ep0 = Some(ring);
            } else if let (true, Some(d)) = (ok, first.and_then(|f| self.devices[f].as_mut())) {
                d.ep0 = Some(ring);
            }
        }
    }
}
