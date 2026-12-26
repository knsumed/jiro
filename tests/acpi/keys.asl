// The keys of a ThinkPad and of an Asus, for the tests to press.
DefinitionBlock ("", "SSDT", 2, "ARCANE", "KEYS", 1)
{
    Scope (\_SB)
    {
        Device (HKEY)
        {
            Name (_HID, EisaId ("LEN0268"))
            Name (ON, 0)
            Name (MASK, 0)
            Name (KEYS, Package (4) { 0, 0, 0, 0 })
            Name (LEFT, 0)
            Method (MHKC, 1) { ON = Arg0 }
            Method (MHKM, 2) { MASK = Arg0 * 2 + Arg1 }
            Method (MHKP, 0)
            {
                If (LEFT == 0) { Return (0) }
                LEFT--
                Return (DerefOf (KEYS [LEFT]))
            }
        }
        Device (ATKD)
        {
            Name (_HID, "ATK0100")
        }
    }
    Method (PRES, 1)
    {
        \_SB.HKEY.KEYS [0] = Arg0
        \_SB.HKEY.KEYS [1] = 0x1016
        \_SB.HKEY.LEFT = 2
        Notify (\_SB.HKEY, 0x80)
        Notify (\_SB.ATKD, 0x13)
    }
}
