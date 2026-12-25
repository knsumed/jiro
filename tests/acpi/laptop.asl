// A laptop, put together the way real ones are: an embedded controller
// that knows two batteries, the mains, the lid and the temperature, a
// chipset behind PCI configuration space, a super I/O chip behind an index.
DefinitionBlock ("", "DSDT", 2, "ARCANE", "LAPTOP", 1)
{
    Name (_S3, Package (4) { 5, 5, 0, 0 })
    Name (_S5, Package (4) { 7, 7, 0, 0 })
    Name (OSYS, 0)
    Name (PWRS, 0)
    Name (SLPT, 0)
    Name (REGS, 0)
    OperationRegion (NVSR, SystemMemory, 0x2000, 0x100)
    Field (NVSR, AnyAcc, Lock, Preserve) { OSNV, 16, LOGN, 8, , 40, MNAM, 128 }
    OperationRegion (DBGP, SystemIO, 0x80, 1)
    Field (DBGP, ByteAcc, NoLock, Preserve) { DBG8, 8 }

    Method (_PTS, 1) { Store (Arg0, SLPT) Store (0xE5, DBG8) Sleep (20) }
    // Woken: how it was, and how often the lid could wake it.
    Name (WOKE, 0)
    Name (LIDA, 0)
    Method (_WAK, 1) { Store (Arg0, WOKE) Notify (\_SB.PWRB, 0x02) Return (Package (2) { 0, 0 }) }

    Scope (\_GPE)
    {
        // The lid switch, behind the chipset; the hot key's, told once.
        Method (_L1D) { \_SB.PCI0.LPCB.LIDS () Notify (\_SB.LID0, 0x80) }
        Method (_E02) { Increment (\_SB.PCI0.LPCB.HOTK) }
    }

    Scope (\_SB)
    {
        Method (_INI)
        {
            If (CondRefOf (\_OSI, Local0))
            {
                If (_OSI ("Linux")) { Store (1000, OSYS) }
                If (_OSI ("Windows 2009")) { Store (2009, OSYS) }
                If (_OSI ("Windows 2015")) { Store (2015, OSYS) }
            }
            Store (OSYS, OSNV)
        }

        Device (PWRB) { Name (_HID, EisaId ("PNP0C0C")) Method (_STA) { Return (0x0F) } }
        Device (LID0)
        {
            Name (_HID, EisaId ("PNP0C0D"))
            Method (_LID) { Return (\_SB.PCI0.LPCB.EC0.LIDO) }
            Name (_PRW, Package (2) { 0x1D, 3 })
            Method (_PSW, 1) { If (Arg0) { Increment (LIDA) } Else { Store (Or (LIDA, 0x80), LIDA) } }
        }
        // It wakes the machine from a light sleep only.
        Device (SLPB) { Name (_HID, EisaId ("PNP0C0E")) Name (_PRW, Package (2) { 0x0B, 1 }) }

        Device (PCI0)
        {
            Name (_HID, EisaId ("PNP0A08"))
            Name (_CID, EisaId ("PNP0A03"))
            Name (_ADR, 0)
            Method (_BBN) { Return (0) }
            Name (_CRS, ResourceTemplate () { WordBusNumber (ResourceProducer, MinFixed, MaxFixed, PosDecode, 0, 0, 0xFF, 0, 0x100) })

            // A disk behind a bridge.
            Device (RP01)
            {
                Name (_ADR, 0x001C0000)
                Device (PXSX)
                {
                    Name (_ADR, 0x00000002)
                    OperationRegion (PCFG, PCI_Config, 0, 0x40)
                    Field (PCFG, WordAcc, NoLock, Preserve) { VEND, 16, DEVI, 16, Offset (0x3C), INTL, 8 }
                }
            }

            Device (LPCB)
            {
                Name (_ADR, 0x001F0000)
                Name (HOTK, 0)
                OperationRegion (LPCR, PCI_Config, 0x40, 0xC0)
                Field (LPCR, AnyAcc, NoLock, Preserve) { Offset (0x20), PARC, 8, PBRC, 8, , 1, LIDP, 1 }
                Method (LIDS) { XOr (LIDP, One, LIDP) }

                Device (SIO0)
                {
                    Name (_HID, EisaId ("PNP0A06"))
                    OperationRegion (SIOR, SystemIO, 0x2E, 2)
                    Field (SIOR, ByteAcc, NoLock, Preserve) { INDX, 8, DATA, 8 }
                    IndexField (INDX, DATA, ByteAcc, NoLock, Preserve)
                    {
                        Offset (0x07), LDN, 8, Offset (0x30), ACTR, 1, , 3, MODE, 2, Offset (0x60), IOAH, 8, IOAL, 8
                    }
                    Method (PORT, 1) { Store (Arg0, LDN) Store (One, ACTR) Store (2, MODE) Return (Or (ShiftLeft (IOAH, 8), IOAL)) }
                }

                // Four pages of a small memory, chosen by a register.
                OperationRegion (PAGR, SystemMemory, 0x3000, 0x20)
                Field (PAGR, ByteAcc, NoLock, Preserve) { PAGE, 8 }
                BankField (PAGR, PAGE, 1, ByteAcc, NoLock, WriteAsZeros) { Offset (0x10), PG1A, 8, PG1B, 4 }
                BankField (PAGR, PAGE, 2, ByteAcc, NoLock, WriteAsOnes) { Offset (0x10), PG2A, 8, PG2B, 4 }

                Device (EC0)
                {
                    Name (_HID, EisaId ("PNP0C09"))
                    Name (_UID, 1)
                    Name (_GPE, 0x17)
                    Name (_CRS, ResourceTemplate ()
                    {
                        IO (Decode16, 0x62, 0x62, 1, 1)
                        IO (Decode16, 0x66, 0x66, 1, 1)
                    })
                    Name (ECOK, 0)
                    Mutex (ECMX, 0)
                    Method (_REG, 2) { If (LEqual (Arg0, 3)) { Store (Arg1, ECOK) Increment (REGS) } }

                    OperationRegion (ERAM, EmbeddedControl, 0, 0xFF)
                    Field (ERAM, ByteAcc, Lock, Preserve)
                    {
                        LIDO, 1, ACIN, 1, B0IN, 1, B1IN, 1,
                        Offset (0x04), TCPU, 8, TGPU, 8,
                        Offset (0x10), BSEL, 8,
                        Offset (0x20), BDCP, 16, BFCP, 16, BDVT, 16, BCYC, 16, BSTS, 8, , 8, BRAT, 16, BREM, 16, BVLT, 16,
                        Offset (0x40), BMOD, 96
                    }

                    // The mains came or went; a battery changed; the button.
                    Method (_Q26) { Notify (AC, 0x80) Sleep (15) Notify (BAT0, 0x80) }
                    Method (_Q2A) { Notify (BAT1, 0x81) }
                    Method (_Q54) { Notify (PWRB, 0x80) }

                    // One window for both batteries: who reads chooses first.
                    Method (GBIF, 2, Serialized)
                    {
                        Acquire (ECMX, 0xFFFF)
                        Store (Arg0, BSEL)
                        Store (BDCP, Index (Arg1, 1))
                        Store (BFCP, Index (Arg1, 2))
                        Store (BDVT, Index (Arg1, 4))
                        Store (Divide (BFCP, 20), Index (Arg1, 5))
                        Store (BMOD, Index (Arg1, 9))
                        Release (ECMX)
                        Return (Arg1)
                    }
                    Method (GBST, 1, Serialized)
                    {
                        Name (STAT, Package () { 0, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF })
                        Acquire (ECMX, 0xFFFF)
                        Store (Arg0, BSEL)
                        And (BSTS, 3, Index (STAT, 0))
                        Store (BRAT, Local0)
                        // The controller's number has a sign.
                        If (And (Local0, 0x8000)) { Subtract (0x10000, Local0, Local0) }
                        Store (Local0, Index (STAT, 1))
                        Store (BREM, Index (STAT, 2))
                        Store (BVLT, Index (STAT, 3))
                        Release (ECMX)
                        Return (STAT)
                    }

                    Device (BAT0)
                    {
                        Name (_HID, EisaId ("PNP0C0A"))
                        Name (_UID, 0)
                        Name (BIFP, Package (13) { 1, 0xFFFFFFFF, 0xFFFFFFFF, 1, 0xFFFFFFFF, 0, 0, 1, 1, "", " 1234", "LION", "Arcane Works" })
                        Method (_STA) { If (B0IN) { Return (0x1F) } Return (0x0F) }
                        Method (_BIF) { Return (GBIF (0, BIFP)) }
                        Method (_BST) { Return (GBST (0)) }
                        Name (_PCL, Package () { \_SB })
                    }
                    // This one tells more (_BIX), in mWh.
                    Device (BAT1)
                    {
                        Name (_HID, EisaId ("PNP0C0A"))
                        Name (_UID, 1)
                        Name (BIXP, Package () { 1, 1, 0, 0, 1, 11400, 0, 0, 0, 100000, 0, 0, 0, 0, 1, 1, "BIX-1", "", "LION", "Arcane Works", 1 })
                        Method (_STA) { If (B1IN) { Return (0x1F) } Return (0x0F) }
                        Method (_BIX)
                        {
                            Store (1, BSEL)
                            Store (BDCP, Index (BIXP, 2))
                            Store (BFCP, Index (BIXP, 3))
                            Store (BCYC, Index (BIXP, 8))
                            Return (BIXP)
                        }
                        Method (_BST) { Return (GBST (1)) }
                    }
                    Device (AC)
                    {
                        Name (_HID, "ACPI0003")
                        Method (_PSR) { Store (ACIN, PWRS) Return (PWRS) }
                    }
                }
            }
        }

        // Not there: nothing under it is touched.
        Device (GONE)
        {
            Name (_ADR, 5)
            Method (_STA) { Return (0) }
            Method (_INI) { Store (1, OSYS) }
            Device (LID1) { Name (_HID, EisaId ("PNP0C0D")) Method (_LID) { Return (0) } }
        }
    }

    Scope (\_TZ)
    {
        Method (KELV, 1) { Return (Add (2732, Multiply (Arg0, 10))) }
        ThermalZone (THM0) { Method (_TMP) { Return (KELV (\_SB.PCI0.LPCB.EC0.TCPU)) } Method (_CRT) { Return (KELV (100)) } }
        ThermalZone (THM1) { Method (_TMP) { Return (KELV (\_SB.PCI0.LPCB.EC0.TGPU)) } }
    }
}
