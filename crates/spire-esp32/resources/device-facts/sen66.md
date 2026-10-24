# SEN66 — protocol facts

Part number `sen66`. A Sensirion **SEN66** environmental sensor on **I²C**, address `0x6B`
(`SEN66_I2C_ADDR_6B`, `sen66_i2c.h`): PM masses, humidity, temperature, VOC and NOx indexes, and CO₂ —
every channel in one frame. Its near miss is the **SPS30** (`sps30.md`): the same Sensirion CRC-8 and
the same `0xD033` serial, but another address, other command words, and nine scaled integers where the
SPS30 sends ten floats.

Derived from Sensirion's driver `raspberry-pi-i2c-sen66` (`sen66_i2c.c`/`.h`, `sensirion_i2c.c`/`.h`;
BSD-3, upstream `main`), symbols cited. An **implementation, not the datasheet**.

## Commands (16-bit, MSB first)

- `0x0021` start continuous measurement — **no argument**; wait **50 ms**;
- `0x0104` stop — wait **1400 ms**, the fan's spin-down;
- `0x0202` data-ready → 1 word: first byte padding, second `0x01` ready / `0x00` not;
- `0x0300` read measured values, as integers → **9 words**;
- `0xD033` serial number → 16 words (32 bytes); `0xD014` product name, `0xD002` product type,
  `0xD100` version, `0xD206` device status (clear with `0xD210`), `0xD304` reset (1200 ms);
- `0x5607` fan cleaning (500 ms); `0x0316` number concentrations; `0x0405` raw values;
- CO₂ only: `0x6711` automatic self-calibration, `0x6720` ambient pressure, `0x6736` altitude.

## How a command is framed

One write of the **bare two-byte command**, MSB first, with **no CRC on the command**
(`sensirion_i2c_add_command16_to_buffer`); an **argument word carries its own CRC**
(`sensirion_i2c_add_uint16_t_to_buffer`). A read is a **separate** exchange after it
(`sensirion_i2c_read_data_inplace`), not one combined write-then-read, and the driver sleeps
**20 ms** before that read.

## Reply shape

Each word is big-endian and followed by its own CRC, verified and then compacted in place, so the
caller holds plain words.

`0x0300` returns **18 data bytes** (27 on the wire), in this order:

| # | value | raw | scale | unit |
|---|-------|-----|-------|------|
| 1–4 | mass PM1.0, PM2.5, PM4.0, PM10 | uint16 | ÷10 | µg/m³ |
| 5 | relative humidity | int16 | ÷100 | %RH |
| 6 | temperature | int16 | ÷200 | °C |
| 7 | VOC index | int16 | ÷10 | 0–500 |
| 8 | NOx index | int16 | ÷10 | 0–500 |
| 9 | CO₂ | uint16 | — | ppm |

`0xFFFF` (uint16) and `0x7FFF` (int16) mean **unknown**: VOC and NOx for the first 10–11 s after
power-on or reset, CO₂ for the first 5–6 s. The frame is still valid; the *value* is what is missing.

## Checksum

CRC-8 over each 2-byte word, MSB-first (`sensirion_i2c_generate_crc`): polynomial `0x31`
(x⁸+x⁵+x⁴+1), init `0xFF`, no final XOR. A disagreeing CRC rejects the reply.

## What a bad reply looks like

- corrupt: a word's CRC disagrees → the read fails; the frame is not a sample;
- absent: the write or read fails at the bus → the sensor is absent, not a zero reading;
- not ready: the data-ready byte reads `0x00` → no new frame yet; the driver does not read.
