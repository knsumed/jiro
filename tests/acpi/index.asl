// Fields that make many accesses of one read or write. Not a real machine.
DefinitionBlock ("", "SSDT", 2, "ARCANE", "INDEX", 1)
{
    OperationRegion (R, SystemMemory, 0, 0x10000)
    // As long as they come: one access for each byte.
    Field (R, ByteAcc, NoLock, WriteAsZeros) { LONG, 524280 }
    // An index and its data of eight accesses each, for every byte.
    Field (R, ByteAcc, NoLock, WriteAsZeros) { IDX, 64, DAT, 64 }
    IndexField (IDX, DAT, ByteAcc, NoLock, WriteAsZeros) { MANY, 524280 }
    // An index is a number: this is none.
    IndexField (LONG, DAT, ByteAcc, NoLock, WriteAsZeros) { MORE, 524280 }

    Method (WLNG) { Store (0, LONG) Return (1) }
    Method (WMNY) { Store (0, MANY) Return (1) }

    // The lock the firmware has too.
    Field (R, ByteAcc, Lock, Preserve) { LCKD, 8 }
    Method (WLCK) { Store (5, LCKD) Return (1) }
    Method (ACQU) { If (Acquire (\_GL, 100)) { Return (7) } Release (\_GL) Return (1) }
}
