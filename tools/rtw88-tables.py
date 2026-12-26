#!/usr/bin/env python3
"""The tables of jinxed/src/wifi/realtek/ac from those of Linux' rtw88:

    python3 -I tools/rtw88-tables.py DIR-OF-RTW88 jinxed/src/wifi/realtek/ac

What is read is "GPL-2.0 OR BSD-3-Clause" (its SPDX lines) and used under the
second. Written are, for each chip, a .bin with the values for its registers,
without those for wirings it is not sold with or that jinxed does not drive,
and tables.rs with how it is switched on and how loud it may send.

The .bin: seven offsets (u32), then the parts MAC, BB, AGC, AGC of the shared
antenna, calibration, radio A, radio B. A part is a row of choices: how many
ways there are (u8), each with the conditions for it (u8 how many, u32 each:
rtw88's phy_cond; none: always; for 8812a and 8821a see `first`), how many values (u16), and these: register
and value (u16 u32), or for a radio both in one u32. The first way of which a
condition holds counts.
"""
import re
import struct
import sys

SRC, OUT = sys.argv[1], sys.argv[2]
CHIPS = {'8812a': None, '8821a': None, '8821c': (0, 2, 4, 6), '8822b': (2, 3, 5), '8822c': (0, 1, 2, 3, 4, 5, 6)}
INTF = 1 | 2  # PCI Express and USB, not SDIO.


def text(name):
    s = open(f'{SRC}/{name}').read()
    assert 'SPDX-License-Identifier: GPL-2.0 OR BSD-3-Clause' in s[:200], name
    return re.sub(r'/\*.*?\*/', '', s, flags=re.S)


def numbers(s, name):
    m = re.search(r'\b%s\[\] = \{(.*?)\n\};' % name, s, re.S)
    return [int(x, 0) for x in re.findall(r'-?\b(?:0[xX][0-9a-fA-F]+|\d+)\b', m[1])] if m else []


def first(c, kinds):
    """The conditions of the first chips: which amplifiers are on the board (4
    bits), and the kind of each (4 bits each)."""
    assert not c & 0x0F00F000
    k = [kinds >> 8 * i & 15 if c >> i & 1 else 0 for i in range(4)]
    return c & 15 | sum(v << 4 + 4 * i for i, v in enumerate(k))


def choices(v, rfes):
    """[(conditions, [(addr, data)])] in groups."""
    groups, plain, ways = [], [], None
    for i in range(0, len(v), 2):
        a, d = v[i], v[i + 1]
        if a >> 31:
            kind = a >> 28 & 3
            if kind == 0:
                if plain:
                    groups.append([((), plain)])
                plain, ways = [], []
            if kind == 3:
                groups.append(ways)
                ways = None
            elif kind == 2:
                ways.append(((), []))
            else:
                ways.append(((a & 0x0F00FFFF,) if rfes else (first(a, d),) if a >> 8 & 15 in (0, 2) else None, []))
        elif a >> 30:
            pass
        elif ways is None:
            plain.append((a, d))
        else:
            ways[-1][1].append((a, d))
    if plain:
        groups.append([((), plain)])
    out = []
    for ways in groups:
        kept = []
        for conds, vals in ways:
            if conds is None:
                continue
            if conds and rfes:
                c = conds[0]
                if c & 0xFF not in rfes or c >> 8 & 15 and not c >> 8 & INTF:
                    continue
            if kept and kept[-1][1] == vals and conds and kept[-1][0]:
                kept[-1] = (kept[-1][0] + conds, vals)
            else:
                kept.append((conds, vals))
        # What all ways share at the start or at the end is for all.
        if len(kept) > 1 and not kept[-1][0]:
            n = 0
            while all(n < len(v) and v[n] == kept[0][1][n] for _, v in kept):
                n += 1
            if n:
                out.append([((), kept[0][1][:n])])
                kept = [(c, v[n:]) for c, v in kept]
        if any(v for _, v in kept):
            out.append(kept)
    merged = []
    for g in out:
        if merged and len(g) == 1 and not g[0][0] and len(merged[-1]) == 1 and not merged[-1][0][0]:
            merged[-1] = [((), merged[-1][0][1] + g[0][1])]
        else:
            merged.append(g)
    return merged


def pack(groups, radio):
    b = b''
    for ways in groups:
        b += bytes([len(ways)])
        for conds, vals in ways:
            b += bytes([len(conds)]) + b''.join(struct.pack('<I', c) for c in conds) + struct.pack('<H', len(vals))
            for a, d in vals:
                # 0xFE and 0xFFE are pauses.
                b += struct.pack('<I', (a & 0xFF) << 20 | d & 0xFFFFF | (a == 0xFFE) << 31) if radio else struct.pack('<HI', a, d)
    return b


def power(s, chip, flow):
    names = re.findall(r'\b(trans_\w+)', re.search(r'\bcard_%s_flow_%s\[\] = \{(.*?)\};' % (flow, chip), s, re.S)[1])
    out = []
    env = {'BIT': lambda n: 1 << n}
    for n in names:
        body = re.search(r'\b%s\[\] = \{(.*?)\n\};' % n, s, re.S)[1]
        for row in re.findall(r'\{(.*?)\}', body, re.S):
            f = [x.strip() for x in row.split(',')]
            if 'CMD_END' in f[4]:
                continue
            cut = 0xFF if 'ALL' in f[1] else sum(1 << ('TEST', 'A', 'B', 'C', 'D', 'E', 'F', 'G').index(c) for c in re.findall(r'CUT_(\w+?)_MSK', f[1]))
            intf = 3 if 'ALL' in f[2] else ('PCI' in f[2]) | ('USB' in f[2]) << 1
            if not intf or 'SDIO' in f[3]:
                continue
            cmd = re.search(r'CMD_(\w+)', f[4])[1]
            if cmd == 'DELAY':
                us = int(f[0], 0) * (1 if 'US' in f[6] else 1000)
                out.append(f'({us}, {cut:#04x}, {intf}, 2, 0, 0)')
            else:
                k = {'WRITE': 0, 'POLLING': 1}[cmd]
                out.append(f'({int(f[0], 0):#06x}, {cut:#04x}, {intf}, {k}, {eval(f[5], env):#04x}, {eval(f[6], env):#04x})')
    return out


RATES = {0xC20: 0, 0xC24: 4, 0xC28: 8, 0xC2C: 12, 0xC30: 16, 0xC34: 20, 0xC38: 24}
SECTIONS = ((0, 4), (4, 12), (12, 20), (20, 28))


def loud(s, chip, pg, lmt):
    v = numbers(s, f'rtw{chip}_bb_pg{pg}')
    by = [[0] * 28, [0] * 28]
    for i in range(0, len(v), 6):
        band, path, _, addr, _, data = v[i:i + 6]
        addr = 0xC00 | addr & 0xFF
        if band or path > 1 or addr not in RATES:
            continue
        for k in range(4):
            x = data >> 8 * k & 0xFF
            by[path][RATES[addr] + k] = x if chip == '8822c' else (x >> 4) * 10 + (x & 15)
    base = [[by[p][b - 1] for _, b in SECTIONS] for p in (0, 1)]
    most = 127 if chip == '8822c' else 63
    ww = [[most] * 4 for _ in range(14)]
    v = numbers(s, f'rtw{chip}_txpwr_lmt{lmt}')
    for i in range(0, len(v), 6):
        _, band, bw, rs, ch, l = v[i:i + 6]
        if band == 0 and bw == 0 and rs < 4 and 1 <= ch <= 14:
            ww[ch - 1][rs] = min(ww[ch - 1][rs], l)
    diff = [[by[p][r] - base[p][k] for k, (a, b) in enumerate(SECTIONS) for r in range(a, b)] for p in (0, 1)]
    cap = [[max(-128, l - base[0][k]) for k, l in enumerate(row)] for row in ww]
    return f'    Loud {{ by_rate: {diff}, cap: {cap} }},\n'


rs = '''//! Written by tools/rtw88-tables.py from Linux' drivers/net/wireless/realtek/
//! rtw88 (rtw8821c.c, rtw8822b.c, rtw8822c.c, and the _table.c of all five), which is
//! GPL-2.0 OR BSD-3-Clause and is used here under the second: see ac.rs.

use super::Loud;

/// How the power is switched: register (or how many us), a bit for each of the
/// chip's versions, the wires (1 PCI, 2 USB), what (0 write, 1 wait for, 2
/// pause), the bits and their value.
pub type Switch = (u16, u8, u8, u8, u8, u8);
'''
for chip, rfes in CHIPS.items():
    s, t = text(f'rtw{chip}.c'), text(f'rtw{chip}_table.c')
    parts = [pack(choices(numbers(t, f'rtw{chip}_{n}'), rfes), n[:2] == 'rf') for n in ('mac', 'bb', 'agc', 'agc_btg_type2', 'array_mp_cal_init', 'rf_a', 'rf_b')]
    at, head = 32, b''
    for p in parts:
        head += struct.pack('<I', at)
        at += len(p)
    open(f'{OUT}/{chip}.bin', 'wb').write(head + struct.pack('<I', at) + b''.join(parts))
    print(chip, [len(p) for p in parts])
    for flow, name in (('enable', 'ON'), ('disable', 'OFF'))[:2 if rfes else 1]:
        rows = power(s if rfes else t, chip, flow)
        rs += f'\npub const {name}_{chip.upper()}: &[Switch] = &[\n' + ''.join(f'    {r},\n' for r in rows) + '];\n'
    kinds = {'8812a': (('', ''), ('_rfe3', '')), '8821a': (('', ''),), '8821c': (('_type0', '_type0'),),
             '8822b': (('_type2', '_type2'), ('_type3', '_type0'), ('_type5', '_type5')), '8822c': (('_type0', '_type0'), ('_type0', '_type5'))}[chip]
    rs += f'\npub const LOUD_{chip.upper()}: [Loud; {len(kinds)}] = [\n' + ''.join(loud(t, chip, *k) for k in kinds) + '];\n'
open(f'{OUT}/tables.rs', 'w').write(rs)
