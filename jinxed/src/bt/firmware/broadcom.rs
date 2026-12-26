//! Broadcom's work as they are, most of them. A .hcd file, which their
//! makers give for some, is a list of commands: it is sent if somebody put
//! it on the disk (arcane has none), as Broadcom's own programs do: a
//! command to begin, those of the file, the last of which starts it.

use super::*;

const DOWNLOAD: u16 = 0xFC2E;
const MOST: usize = 1 << 20;

pub(super) async fn run(p: &Port, id: Id) -> Result<(), Fault> {
    let Ok(mut f) = File::open(p, named(format_args!("BCM-{:04x}-{:04x}.hcd", id.vendor, id.product))) else { return Ok(()) };
    let len = f.len(MOST)?;
    p.ask(DOWNLOAD, &[]).await?;
    p.sleep(50).await;
    let mut at = 0;
    while at < len {
        let [a, b, n] = f.get(at)?;
        let mut data = [0; 255];
        let data = &mut data[..n as usize];
        f.read(at + 3, data)?;
        p.ask(u16::from_le_bytes([a, b]), &[data]).await?;
        at += 3 + data.len();
    }
    p.log(format_args!("bluetooth: Broadcom, {} bytes sent", len));
    p.sleep(250).await;
    Ok(())
}
