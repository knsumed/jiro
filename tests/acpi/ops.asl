// What AML's operations give, checked by the table itself: `MAIN` returns
// the number of the first check that is wrong, or 0. ACPICA's own
// interpreter says 0 too (tools/make-aml-fixtures.sh asks it).
DefinitionBlock ("", "DSDT", 2, "ARCANE", "OPS", 1)
{
    Name (BAD, Zero)
    Name (NUMB, 0x1234)
    Name (TEXT, "arcane")
    Name (BUFF, Buffer (8) { 1, 2, 3, 4 })
    Name (PACK, Package () { 5, "six", Package () { 7, 8 }, NUMB, LATE, FUNC, DEVA, 0xFFFFFFFFFFFFFFFF })
    Name (LATE, "defined after")
    Name (LIST, Package (6) { 10, 20, 30, 40, 50 })
    Name (DEEP, Package () { Package () { 1, Package () { 2 } } })
    Alias (NUMB, ALIA)
    Device (DEVA) { Name (_ADR, 3) Name (INSD, 0x77) Method (UPPR) { Return (Add (NUMB, INSD)) } }
    Mutex (MUTX, 3)
    Event (EVNT)
    OperationRegion (RAM, SystemMemory, 0x1000, 0x100)

    Method (IS, 3, Serialized) { If (LAnd (LNotEqual (Arg0, Arg1), LEqual (BAD, Zero))) { Store (Arg2, BAD) } }
    Method (FUNC) { Return (0x42) }
    Method (ADDS, 7) { Return (Add (Arg0, Add (Arg1, Add (Arg2, Add (Arg3, Add (Arg4, Add (Arg5, Arg6))))))) }
    Method (FACT, 1) { If (LLessEqual (Arg0, 1)) { Return (1) } Return (Multiply (Arg0, FACT (Subtract (Arg0, 1)))) }
    Method (SETR, 1) { Store (0x99, Arg0) }
    Method (SETV, 1) { Store (0x55, Arg0) Return (Arg0) }
    Method (WMTX, 1) { Store (Acquire (MUTX, 0xFFFF), Local0) Add (Arg0, 1, Arg0) Release (MUTX) Return (Add (Local0, Arg0)) }
    Method (LOCL) {
        Name (MINE, 5)
        Method (HERE) { Return (6) }
        Increment (MINE)
        If (LEqual (MINE, HERE ())) { Return (MINE) }
        Return (0)
    }
    Method (NONE) { Noop }

    Method (ARIT) {
        IS (Add (1, 2), 3, 1)
        IS (Subtract (1, 2), 0xFFFFFFFFFFFFFFFF, 2)
        IS (Multiply (7, 6), 42, 3)
        Divide (47, 5, Local0, Local1)
        IS (Local0, 2, 4)
        IS (Local1, 9, 5)
        IS (Mod (47, 5), 2, 6)
        IS (ShiftLeft (1, 40), 0x10000000000, 7)
        IS (ShiftRight (0x100, 4), 0x10, 8)
        IS (And (0xF0F0, 0xFF00), 0xF000, 9)
        IS (Or (0xF0, 0x0F), 0xFF, 10)
        IS (XOr (0xFF, 0x0F), 0xF0, 11)
        IS (NAnd (0xF0, 0xFF), 0xFFFFFFFFFFFFFF0F, 12)
        IS (NOr (0xF0, 0x0F), 0xFFFFFFFFFFFFFF00, 13)
        IS (Not (Zero), Ones, 14)
        IS (FindSetLeftBit (0x90), 8, 15)
        IS (FindSetRightBit (0x90), 5, 16)
        IS (FindSetLeftBit (0), 0, 17)
        IS (FindSetRightBit (0), 0, 18)
        IS (FromBCD (0x1234), 1234, 19)
        IS (ToBCD (1234), 0x1234, 20)
        Store (5, Local2) Increment (Local2) Increment (Local2) Decrement (Local2)
        IS (Local2, 6, 21)
        Local3 = (3 + 4) * 2 - 1
        IS (Local3, 13, 22)
        IS (ShiftLeft (1, 64), Zero, 23)
        Subtract (Zero, One, Local4) Add (Local4, 2, Local4)
        IS (Local4, 1, 24)
    }

    Method (LOGI) {
        IS (LAnd (1, 0), Zero, 30)
        IS (LOr (1, 0), Ones, 31)
        IS (LNot (5), Zero, 32)
        IS (LEqual (NUMB, 0x1234), Ones, 33)
        IS (LGreater ("b", "abc"), Ones, 34)
        IS (LLess ("ab", "abc"), Ones, 35)
        IS (LEqual ("arcane", TEXT), Ones, 36)
        IS (LGreaterEqual (3, 3), Ones, 37)
        IS (LEqual (Buffer () { 1, 2 }, Buffer () { 1, 2 }), Ones, 38)
        IS (LEqual (Buffer () { 1, 2 }, Buffer () { 1, 2, 0 }), Zero, 39)
        IS (LGreater (Buffer () { 2 }, Buffer () { 1, 2 }), Ones, 40)
        IS (LEqual (0x1234, "1234"), Ones, 41)
    }

    Method (CONV) {
        IS (ToInteger ("0x1F"), 0x1F, 50)
        IS (ToInteger ("77"), 77, 51)
        IS (ToInteger (Buffer () { 0x34, 0x12 }), 0x1234, 52)
        IS (ToString (Buffer () { 0x61, 0x62, 0, 0x63 }), "ab", 53)
        IS (ToString (Buffer () { 0x61, 0x62, 0x63 }, 2), "ab", 54)
        IS (ToDecimalString (1234), "1234", 55)
        IS (ToDecimalString (Buffer () { 1, 20, 255 }), "1,20,255", 56)
        IS (ToHexString (0x12AB), "00000000000012AB", 49)
        IS (ToHexString (Buffer () { 1, 0xAB }), "0x01,0xAB", 57)
        ToBuffer (NUMB, Local0) IS (SizeOf (Local0), 8, 58)
        IS (ToBuffer ("ab"), Buffer () { 0x61, 0x62, 0 }, 59)
        IS (Concatenate ("a", "bc"), "abc", 60)
        IS (Concatenate ("a", 0x12), "a0000000000000012", 61)
        IS (Concatenate (Buffer () { 1 }, Buffer () { 2, 3 }), Buffer () { 1, 2, 3 }, 62)
        Concatenate (NUMB, 2, Local0) IS (SizeOf (Local0), 16, 63)
        IS (Mid ("abcdef", 2, 3), "cde", 64)
        IS (Mid (Buffer () { 1, 2, 3, 4 }, 3, 9), Buffer () { 4 }, 65)
        IS (Mid ("abc", 9, 1), "", 66)
        IS (Add ("10", 1), 0x11, 67)
        IS (Concatenate ("x", Buffer () { 1, 0xAB }), "x0x01 0xAB", 68)
        IS (Concatenate (Buffer () { 1 }, "ab"), Buffer () { 1, 0x61, 0x62, 0 }, 76)
        Store (Buffer () { 1, 0xAB }, TEXT) IS (TEXT, "0x01 0xAB", 77)
        // A name keeps its kind: what is stored becomes that.
        Store ("ABC", NUMB) IS (NUMB, 0xABC, 69) Store (0x1234, NUMB)
        Store ("jx", TEXT) IS (TEXT, "jx", 70)
        Store (Buffer () { 9, 9 }, BUFF) IS (BUFF, Buffer (8) { 9, 9 }, 71)
        Store (0x0807060504030201, BUFF) IS (BUFF, Buffer (8) { 1, 2, 3, 4, 5, 6, 7, 8 }, 72)
        // ... but `CopyObject` changes it.
        CopyObject ("now text", ALIA) IS (NUMB, "now text", 73)
        CopyObject (0x1234, NUMB)
        Store (ConcatenateResTemplate (ResourceTemplate () { IO (Decode16, 0x62, 0x62, 1, 1) }, ResourceTemplate () { IRQNoFlags () { 1 } }), Local0)
        IS (SizeOf (Local0), 13, 74)
        IS (DerefOf (Index (Local0, 8)), 0x22, 75)
    }

    Method (REFS) {
        IS (SizeOf (PACK), 8, 80)
        IS (DerefOf (Index (PACK, 0)), 5, 81)
        IS (DerefOf (Index (PACK, 1)), "six", 82)
        IS (DerefOf (Index (DerefOf (Index (PACK, 2)), 1)), 8, 83)
        IS (DerefOf (Index (PACK, 3)), 0x1234, 84)
        IS (DerefOf (Index (PACK, 4)), "defined after", 85)
        Store (Index (LIST, 2), Local0)
        IS (DerefOf (Local0), 30, 86)
        Store (77, Index (LIST, 5))
        IS (DerefOf (Index (LIST, 5)), 77, 87)
        // A copy is a copy.
        Store (LIST, Local1) Store (1, Index (Local1, 0))
        IS (DerefOf (Index (LIST, 0)), 10, 88)
        IS (DerefOf (Index (Local1, 0)), 1, 89)
        Store (3, Local2) SETR (RefOf (Local2)) IS (Local2, 0x99, 90)
        SETR (RefOf (NUMB)) IS (NUMB, 0x99, 91) Store (0x1234, NUMB)
        IS (SETV (NUMB), 0x55, 92) IS (NUMB, 0x1234, 93)
        IS (DerefOf (RefOf (NUMB)), 0x1234, 94)
        IS (CondRefOf (NOPE), Zero, 95)
        IS (CondRefOf (NUMB, Local3), Ones, 96)
        IS (DerefOf (Local3), 0x1234, 97)
        Store ("\\DEVA.INSD", Local6) IS (DerefOf (Local6), 0x77, 98)
        IS (ObjectType (NUMB), 1, 99)
        IS (ObjectType (TEXT), 2, 100)
        IS (ObjectType (BUFF), 3, 101)
        IS (ObjectType (PACK), 4, 102)
        IS (ObjectType (DEVA), 6, 103)
        IS (ObjectType (EVNT), 7, 104)
        IS (ObjectType (FUNC), 8, 105)
        IS (ObjectType (MUTX), 9, 106)
        IS (ObjectType (RAM), 10, 107)
        IS (ObjectType (Index (PACK, 1)), 2, 108)
        IS (Match (LIST, MEQ, 30, MTR, 0, 0), 2, 109)
        IS (Match (LIST, MGT, 15, MLT, 45, 2), 2, 110)
        IS (Match (LIST, MGE, 99, MTR, 0, 0), Ones, 111)
        IS (SizeOf (DerefOf (Index (DerefOf (Index (DEEP, 0)), 1))), 1, 112)
        Store (0xEE, Index (BUFF, 1)) IS (DerefOf (Index (BUFF, 1)), 0xEE, 113)
        Store ("six", Local4) Store (0x78, Index (Local4, 2)) IS (Local4, "six", 114)
        Store (PACK, Local5) IS (DerefOf (Index (Local5, 7)), Ones, 115)
    }

    Method (FLOW) {
        Store (0, Local0) Store (0, Local1)
        While (LLess (Local0, 10)) {
            Increment (Local0)
            If (LEqual (Local0, 3)) { Continue }
            If (LEqual (Local0, 7)) { Break } Else { Add (Local1, Local0, Local1) }
        }
        IS (Local0, 7, 120)
        IS (Local1, 18, 121)
        If (Zero) { Store (1, Local2) } ElseIf (One) { Store (2, Local2) } Else { Store (3, Local2) }
        IS (Local2, 2, 122)
        If (One) { Store (4, Local2) } Else { Store (5, Local2) }
        IS (Local2, 4, 123)
        Switch (ToInteger (Local2)) { Case (3) { Store (6, Local2) } Case (4) { Store (7, Local2) } Default { Store (8, Local2) } }
        IS (Local2, 7, 124)
        IS (FACT (10), 3628800, 125)
        IS (ADDS (1, 2, 3, 4, 5, 6, 7), 28, 126)
        IS (LOCL (), 6, 127)
        IS (LOCL (), 6, 128)
        IS (\DEVA.UPPR (), 0x12AB, 129)
        IS (WMTX (4), 5, 130)
        Signal (EVNT) IS (Wait (EVNT, 10), Zero, 131) IS (Wait (EVNT, 10), Ones, 132)
        NONE ()
        // Enough loops and buffers to need the room again many times.
        Store (0, Local3) Store ("", Local4)
        While (LLess (Local3, 5000)) {
            Store (Concatenate (Buffer (200) {}, Local3), Local4)
            Store (Package () { 1, "x", Package (1) {} }, Local5)
            Store (Local4, Index (DerefOf (Index (Local5, 2)), 0))
            Increment (Local3)
        }
        IS (SizeOf (DerefOf (Index (DerefOf (Index (Local5, 2)), 0))), 208, 133)
        IS (ToInteger (Mid (Local4, 200, 8)), 4999, 134)
    }

    Method (BITS) {
        Store (Buffer (16) { 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0 }, Local0)
        CreateByteField (Local0, 0, BYT0)
        CreateWordField (Local0, 1, WRD1)
        CreateDWordField (Local0, 2, DWR2)
        CreateQWordField (Local0, 0, QWR0)
        CreateBitField (Local0, 1, BIT1)
        CreateField (Local0, 4, 12, TWLV)
        CreateField (Local0, 4, 80, LONG)
        IS (BYT0, 0x12, 140)
        IS (WRD1, 0x5634, 141)
        IS (DWR2, 0xBC9A7856, 142)
        IS (QWR0, 0xF0DEBC9A78563412, 143)
        IS (BIT1, 1, 144)
        // (what `CreateField` makes is a buffer, however short)
        IS (TWLV, Buffer () { 0x41, 0x03 }, 145) IS (Add (TWLV, 0), 0x341, 154)
        Store (LONG, Local1) IS (SizeOf (Local1), 10, 146)
        IS (DerefOf (Index (Local1, 0)), 0x41, 147)
        Store (0xABC, TWLV)
        IS (WRD1, 0x56AB, 148) IS (BYT0, 0xC2, 149)
        Store (0, BIT1) IS (BYT0, 0xC0, 150)
        Store (Ones, LONG) IS (DerefOf (Index (Local0, 7)), 0xFF, 151) IS (DerefOf (Index (Local0, 9)), 0, 152)
        IS (ObjectType (TWLV), 14, 153)
    }

    Method (MAIN, 0, Serialized) {
        ARIT () LOGI () CONV () REFS () FLOW () BITS ()
        Return (BAD)
    }
}
