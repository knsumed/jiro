// A battery whose methods never end: jinxed stops them, and everything else
// goes on meanwhile.
DefinitionBlock ("", "SSDT", 2, "ARCANE", "ENDLESS", 1)
{
    Device (\_SB.BAT0)
    {
        Name (_HID, EisaId ("PNP0C0A"))
        Method (_BIF) { While (One) { } }
        Method (_BST) { While (One) { } }
    }
}
