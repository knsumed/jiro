// A battery, mains, a lid and a thermal zone for QEMU, which has none
// (tools/test-boot.sh gives it this table with -acpitable). What they say
// is chosen from QEMU's monitor, in two places that only hold what is put
// there: port 0xB3 (the percent, and 0x80 for the mains; 0 at the start:
// 85 percent, on mains) and byte 0x51 of the CMOS memory (1: lid closed).
DefinitionBlock ("", "SSDT", 2, "ARCANE", "FAKEBAT", 1)
{
    Scope (\_SB)
    {
        OperationRegion (APMR, SystemIO, 0xB3, 1)
        Field (APMR, ByteAcc, NoLock, Preserve) { LEVL, 7, ACON, 1 }
        OperationRegion (CMSR, SystemCMOS, 0, 0x80)
        Field (CMSR, ByteAcc, NoLock, Preserve) { Offset (0x51), LIDC, 1 }
        Name (LIDW, 0)
        Name (STAT, Package () { 0, 0, 0, 11900 })

        Method (LEFT) { If (LEqual (LEVL, 0)) { Return (85) } Return (LEVL) }
        Method (PLUG) { Return (LOr (ACON, LEqual (LEVL, 0))) }

        Device (BAT0)
        {
            Name (_HID, EisaId ("PNP0C0A"))
            Name (_PCL, Package () { \_SB })
            Method (_STA) { Return (0x1F) }
            Method (_BIF) { Return (Package () { 1, 5200, 5000, 1, 11400, 250, 100, 1, 1, "JX-20", "0001", "LION", "Arcane Works" }) }
            Method (_BST, 0, Serialized)
            {
                // Seen to here too: nothing else runs now and then.
                If (LNotEqual (LIDC, LIDW)) { Store (LIDC, LIDW) Notify (LID0, 0x80) }
                If (PLUG ()) { Store (2, Index (STAT, 0)) } Else { Store (1, Index (STAT, 0)) }
                Store (1000, Index (STAT, 1))
                Store (Multiply (LEFT (), 50), Index (STAT, 2))
                Return (STAT)
            }
        }
        Device (AC) { Name (_HID, "ACPI0003") Method (_PSR) { Return (PLUG ()) } }
        Device (LID0) { Name (_HID, EisaId ("PNP0C0D")) Method (_LID) { Return (LNot (LIDC)) } }
    }
    Scope (\_TZ) { ThermalZone (THM0) { Method (_TMP) { Return (3202) } } }
}
