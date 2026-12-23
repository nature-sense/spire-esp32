# SEN66 — protocol facts

Part number `sen66`. A Sensirion **SEN66** environmental sensor on **I²C**, address `0x6B`
(`SEN66_I2C_ADDR_6B`, `sen66_i2c.h`): PM masses, humidity, temperature, VOC and NOx indexes, and CO₂ —
every channel in one frame. Its near miss is the **SPS30** (`sps30.md`): same CRC-8 and `0xD033`
serial, another address, other command words, nine scaled integers where the SPS30 sends ten floats.

Derived from Sensirion's driver `raspberry-pi-i2c-sen66` (`sen66_i2c.c`/`.h`, `sensirion_i2c.c`/`.h`;
BSD-3, upstream `main`), symbols cited. An **implementation, not the datasheet**.

## Commands (16-bit, MSB first)

Every command word is two bytes, MSB first, written **bare** (no CRC). A command with an **argument**
appends checksummed argument words; a command with a **reply** is followed by a separate read after
the **20 ms** reply gap. "words" count *data* words after checksums are stripped (see "Argument
words").

| command | what | argument | reply | wait / note |
|---|---|---|---|---|
| `0x0021` | start continuous measurement | — | — | **50 ms** |
| `0x0104` | stop measurement | — | — | **1400 ms** (fan spin-down) |
| `0x0202` | data ready | — | 1 word: padding, `0x01` ready / `0x00` not | 20 ms |
| `0x0300` | read measured values | — | 9 words (table below) | 20 ms |
| `0x0405` | read raw values | — | 5 words: humidity ÷100, temperature ÷200, VOC & NOx ticks, CO₂ ppm | 20 ms |
| `0x0316` | number concentrations | — | 5 words: PM0.5/1.0/2.5/4.0/10.0, each ÷10 [particles/cm³] | 20 ms |
| `0xD014` | product name | — | 16 words: 32-byte ASCII, null-padded | 20 ms |
| `0xD002` | product type | — | 16 words: 32-byte ASCII, null-padded | 20 ms |
| `0xD033` | serial number | — | 16 words: 32-byte ASCII | 20 ms |
| `0xD100` | firmware version | — | 1 word: high byte major, low byte minor | 20 ms |
| `0xD206` | device status | — | 2 words: 32-bit flag word, big-endian | 20 ms |
| `0xD210` | read and clear device status | — | 2 words: flags before clearing | 20 ms |
| `0xD304` | device reset | — | — | **1200 ms** |
| `0x5607` | fan cleaning | — | — | 20 ms, then **10 s** before measuring |
| `0x6765` | activate SHT heater | — | — | 20 ms, then **20 s** before measuring |
| `0x6790` | SHT heater measurements | — | 2 words: humidity ÷100, temperature ÷200 | 20 ms |
| `0x6181` | VOC algorithm state | read: — / write: 8 bytes (4 words) | read: 4 words (8 bytes) | write waits nothing |
| `0x60D0` | VOC tuning parameters | read: — / write: 6 int16 words | read: 6 int16 words | 20 ms |
| `0x60E1` | NOx tuning parameters | read: — / write: 6 int16 words | read: 6 int16 words | 20 ms |
| `0x6711` | CO₂ automatic self-calibration | read: — / write: 1 word (`0x0001`/`0x0000`) | read: 1 word: padding, `0x01`/`0x00` | 20 ms; idle only, persistent |
| `0x6720` | ambient pressure | read: — / write: 1 word [hPa] | read: 1 word [hPa] | 20 ms; 700–1200 hPa, default 1013 |
| `0x6736` | sensor altitude | read: — / write: 1 word [m] | read: 1 word [m] | 20 ms; 0–3000 m, idle only |
| `0x6707` | forced CO₂ recalibration | 1 word: target [ppm] | 1 word: correction (`0xFFFF` = failed) | **500 ms** before reply; idle only |
| `0x6754` | CO₂ sensor factory reset | — | — | **1400 ms**; idle only |
| `0x60B2` | temperature offset | 4 words: offset ÷200, slope ÷10000, time constant [s], slot 0..4 | — | 20 ms; any state |
| `0x6100` | temperature acceleration | 4 words: k, p, t1, t2 (each ÷10) | — | 20 ms; idle only |

The six VOC/NOx tuning int16 words, in order: `index_offset`, `learning_time_offset_hours`,
`learning_time_gain_hours`, `gating_max_duration_minutes`, `std_initial`, `gain_factor` (the VOC
defaults are 100, 12, 12, 180, 50, 230). The 32-bit device-status flags: bit 4 `fan_error`, bit 6
`rht_error`, bit 7 `gas_error`, bit 9 `co2_2_error`, bit 10 `hcho_error`, bit 11 `pm_error`, bit 12
`co2_1_error`, bit 21 `fan_speed_warning`; other bits are reserved. The forced-recalibration
correction is the raw feedback word — FRC [ppm] = value − 0x8000, and `0xFFFF` here is the
failed-recalibration flag.

## Decontamination, and keeping the indexes warm

Three commands exist for the part's long-term accuracy, and all three are **idle-only** — the part
takes them while it is not measuring, so a cycle is *stop → act → start*:

- **the SHT heater** (`0x6765`) is the decontamination proper: 200 mW for one second, which drives off
  what a long spell at high humidity condenses on the humidity sensor and reverses the creep it
  leaves. It must fade — **20 s** before the ambient temperature is the room's again — and the pair
  it took on the way down is readable at `0x6790` while idle;
- **fan cleaning** (`0x5607`) is the other half: ten seconds at full speed, then the part stops the fan
  and **10 s** must pass before measuring again. It is not the heater and does not replace it;
- **the VOC algorithm state** (`0x6181`) is not a reading but the algorithm's own eight bytes. Read it
  while measuring (each interval, so a sudden power loss loses nothing) or while idle, store it, and
  write it back at the next boot: the state is applied when the next measurement starts, so a warm
  start skips the week the algorithm spends learning a room. **`0x7FFF` is not a state byte** — it is
  the "unknown" marker of a *measurement*, and the state frame carries no such marker;
- the **NOx index has no preservable state** — there is no NOx equivalent of `0x6181`, so only the VOC
  index survives a power cycle.

`0x6790` answers two words — the SHT's humidity (÷100) and temperature (÷200), the same scales as the
ambient pair. Until the heating has finished, both read `0x7FFF`: a frame that is *good* and a value
that is *missing*, which is a failed read rather than 163 °C.

## Argument words

A command word is bare, but every **argument** word carries its own CRC-8 — two data bytes and their
checksum, MSB first, appended in order (`sensirion_i2c_add_uint16_t_to_buffer`,
`sensirion_i2c_add_bytes_to_buffer`). So writing the VOC state is `61 81` followed by four
three-byte groups: **14 bytes on the wire, 12 of information**. A reply is read the same way round:
`sensirion_i2c_read_data_inplace` asks for the *data* length and strips each word's checksum as it
compacts the buffer, which is why the driver above counts wire bytes and this note counts data ones.

## How a command is framed

One write of the **bare two-byte command**, MSB first, with **no CRC on the command**
(`sensirion_i2c_add_command16_to_buffer`); an **argument word carries its own CRC**
(`sensirion_i2c_add_uint16_t_to_buffer`). A read is a **separate** exchange after it
(`sensirion_i2c_read_data_inplace`), not one combined write-then-read, and the driver sleeps
**20 ms** before that read.

## Reply structure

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
