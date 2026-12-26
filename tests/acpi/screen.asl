// The panel of a laptop for QEMU, which has none (tools/test-boot.sh gives
// it this table with -acpitable). The level goes to port 0xE9, which QEMU's
// debugcon writes to a file. Its brightness keys are "pressed" from QEMU's
// monitor, in port 0xB3 (1: brighter, 2: darker), which is looked at with
// the temperature. A second graphics card has a panel too: not that one.
DefinitionBlock ("", "SSDT", 2, "ARCANE", "FAKELCD", 1)
{
    Scope (\_SB)
    {
        OperationRegion (APMR, SystemIO, 0xB3, 1)
        Field (APMR, ByteAcc, NoLock, Preserve) { KEYS, 8 }
        OperationRegion (DBGR, SystemIO, 0xE9, 1)
        Field (DBGR, ByteAcc, NoLock, WriteAsZeros) { DBGC, 8 }
        Name (LEVL, 70)

        Device (PEGP)
        {
            Name (_ADR, 0x00010000)
            Device (LCD0)
            {
                Name (_ADR, 0x0110)
                Method (_BCL) { Return (Package () { 1, 2, 3, 4 }) }
                Method (_BCM, 1) { Store (0xFF, DBGC) }
            }
        }
        Device (GFX0)
        {
            Name (_ADR, 0x00020000)
            Method (_DOD) { Return (Package () { 0x0400 }) }
            Device (DD1F)
            {
                Method (_ADR) { Return (0x0400) }
                // For the mains, for the battery, then all of them, not in
                // order, one twice, and one that is no percent.
                Method (_BCL, 0, Serialized) { Return (Package () { 100, 40, 100, 0, 10, 20, 30, 40, 40, 50, 60, 70, 80, 90, 300 }) }
                Method (_BCM, 1, Serialized) { Store (Arg0, LEVL) Store (Arg0, DBGC) }
                Method (_BQC) { Return (LEVL) }
            }
        }
    }
    Scope (\_TZ)
    {
        ThermalZone (THM1)
        {
            Method (_TMP, 0, Serialized)
            {
                If (LEqual (\_SB.KEYS, 1)) { Notify (\_SB.GFX0.DD1F, 0x86) }
                If (LEqual (\_SB.KEYS, 2)) { Notify (\_SB.GFX0.DD1F, 0x87) }
                Store (0, \_SB.KEYS)
                Return (3102)
            }
        }
    }
}
