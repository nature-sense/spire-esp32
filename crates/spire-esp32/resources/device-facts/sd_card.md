# SD card — protocol facts

Part number `sd_card`. An **SD card** on the **SDMMC** host — the medium a recording session is written
to. It has no register protocol at this driver's layer: once mounted it is a FAT **volume**, and every
call the driver makes is a newlib file call. The SD command layer is the IDF `sdmmc` component's, not
this driver's.

Derived from the IDF `fatfs` and `sdmmc` components — the two symbols this component's own
`sd_card_bus.hpp` names in its TODOs — and from that bus seam. An **implementation, not the SD
specification**: enough to fill in the mount, not authoritative about the card itself.

## The mount

`esp_vfs_fat_sdmmc_mount(mount_point, &host, &slot, &mount_config, &card)` mounts the volume and hands
back the mount point; it returns `ESP_ERR` when no card answered. `mount_point` is the application's —
how the card is wired (slot, host, clock) is the board's, which is what this driver exists to keep out
of the application.

## The volume

Once mounted, a card is a directory in the VFS. The whole of the driver's interface is newlib: `fopen`
with `"ab"` to open a session file for appending, `fwrite` one fixed record, `fflush` to push it out of
the library's buffer, `fclose`, `stat` to ask whether the card is still there and how big a file is,
and `rename` to give a sealed file its final name.

## Free space

`esp_vfs_fat_info(mount_point, &total, &free)` is the filesystem's own free-space query; the used
fraction is `(total - free) * 100 / total`. It is not a byte count the driver keeps: the card is shared
with whatever else the application writes, and only the filesystem knows the whole truth.

## What a bad reply looks like

- absent: the mount returns `ESP_ERR`, or `stat(mount_point)` fails — no card, and `present()` keeps
  reporting that truth;
- pulled mid-write: `fwrite` writes fewer than the record's bytes, or `fflush` fails — the record did
  not arrive, and the caller is told so;
- full: free space is zero — a session is refused before it opens rather than dying on its first record;
- half-written: a power cut between `fwrite` and `fflush` leaves a short trailing record, which the
  count derived from the file's size drops — half a record is not a record.
