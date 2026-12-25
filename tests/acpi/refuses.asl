// A machine that says it has suspend to RAM, but whose chipset does nothing
// when told to: QEMU's pc, its own _S3_ turned off, knows no sleep type 3.
DefinitionBlock ("", "SSDT", 2, "ARCANE", "REFUSES", 1)
{
    Name (\_S3_, Package () { 3, 3, 0, 0 })
}
