// Input devices on I2C as laptops have them: a touchpad on a PCI controller
// of Intel's behind a power resource, a keyboard on AMD's, a touch screen on
// a bus the firmware shares, and some that say too little. Also for QEMU
// (tools/test-boot.sh gives it this table with -acpitable), which has none
// of them: what jinxed says then is tested. There the touchpad's controller
// is a PCI function that is not there.
DefinitionBlock ("", "SSDT", 2, "ARCANE", "I2CHID", 1)
{
    External (\_SB.PCI0, DeviceObj)
    Scope (\_SB)
    {
        Device (AMDC)
        {
            Name (_HID, "AMDI0010")
            Name (_CRS, ResourceTemplate ()
            {
                IRQ (Edge, ActiveHigh, Exclusive) { 3 }
                Memory32Fixed (ReadWrite, 0xFEDC4000, 0x00001000)
            })
            Method (FMCN) { Return (Package () { 0x7A, 0x100, 0x14 }) }
            // Its keyboard, by a name it finds above itself, and an interrupt
            // of the I/O APIC.
            Device (KBD0)
            {
                Name (_HID, "MSFT0001")
                Name (_CID, "PNP0C50")
                Method (_CRS)
                {
                    Name (A, ResourceTemplate () { I2cSerialBusV2 (0x003A, ControllerInitiated, 0x000186A0, AddressingMode7Bit, "AMDC", 0x00, ResourceConsumer, , Exclusive) })
                    Name (B, ResourceTemplate () { Interrupt (ResourceConsumer, Level, ActiveLow, Exclusive) { 0x23 } })
                    Return (ConcatenateResTemplate (A, B))
                }
                Method (_DSM, 4, Serialized)
                {
                    If (LEqual (Arg0, ToUUID ("3cdff6f7-4267-4555-ad05-b30a3d8938de")))
                    {
                        If (LEqual (Arg2, Zero)) { Return (Buffer () { 0x03 }) }
                        If (LEqual (Arg2, One)) { Return (One) }
                    }
                    Return (Buffer () { 0x00 })
                }
            }
        }
        // The Atom's bus with the power chip on it.
        Device (ATOM)
        {
            Name (_HID, "80860F41")
            Name (_SEM, 1)
            Name (_CRS, ResourceTemplate () { Memory32Fixed (ReadWrite, 0xFEDC5000, 0x00001000) })
            Device (TCS0)
            {
                Name (_HID, "ATML1000")
                Name (_CID, "PNP0C50")
                Name (_CRS, ResourceTemplate () { I2cSerialBusV2 (0x004A, ControllerInitiated, 0x00061A80, AddressingMode7Bit, "\\_SB.ATOM", 0x00, ResourceConsumer, , Exclusive) })
            }
        }
        // No bus, and a device that is not there.
        Device (BAD0) { Name (_HID, "XXXX0001") Name (_CID, "PNP0C50") }
        Device (OFF0) { Name (_HID, "XXXX0002") Name (_CID, "PNP0C50") Name (_STA, 0) }
    }
    Scope (\_SB.PCI0)
    {
        Name (WOKE, 0)
        PowerResource (PWR0, 0, 0)
        {
            Name (_STA, 1)
            Method (_ON) { Store (Or (WOKE, 1), WOKE) }
            Method (_OFF) {}
        }
        Device (I2C1)
        {
            Name (_ADR, 0x00150001)
            Method (_PS0) { Store (Or (WOKE, 2), WOKE) }
            Method (SSCN) { Return (Package () { 0x01B0, 0x01FB, 0x1E }) }
            Method (FMCN) { Return (Package () { 0x48, 0xA0, 0x1E }) }
            Device (TPD0)
            {
                Name (_ADR, One)
                Name (_HID, "SYNA2393")
                Name (_CID, "PNP0C50")
                Name (_PR0, Package () { PWR0 })
                // The name of its bus is as long as in a real one.
                Name (SBFB, ResourceTemplate () { I2cSerialBusV2 (0x0000, ControllerInitiated, 0x00061A80, AddressingMode7Bit, "\\_SB.PCI0.I2C1", 0x00, ResourceConsumer, _Y01, Exclusive) })
                Name (SBFG, ResourceTemplate () { GpioInt (Level, ActiveLow, ExclusiveAndWake, PullDefault, 0x0000, "\\_SB.PCI0.GPI0", 0x00, ResourceConsumer) { 0x0055 } })
                Method (_INI) { CreateWordField (SBFB, \_SB.PCI0.I2C1.TPD0._Y01._ADR, BADR) Store (0x2C, BADR) }
                Method (_CRS) { Return (ConcatenateResTemplate (SBFB, SBFG)) }
                Method (_DSM, 4, NotSerialized)
                {
                    If (LAnd (LEqual (Arg0, ToUUID ("3cdff6f7-4267-4555-ad05-b30a3d8938de")), LAnd (LEqual (Arg1, One), LEqual (Arg2, One)))) { Return (0x20) }
                    Return (Buffer (One) { 0x00 })
                }
            }
        }
    }
}
