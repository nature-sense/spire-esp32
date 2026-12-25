// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Platform codec — the typed `crate::platform::Platform` ↔ generic registry JSON
//! (`{ "id", "name", "properties": {flat map} }`) conversions that cross the
//! `spire-knowledge` crate boundary. The knowledge store only deals with the
//! generic JSON; the platform YAML schema + typed view live in `crate::platform`.

use crate::platform::{
    Platform, PlatformArchitecture, PlatformDeploy, PlatformDevice, PlatformDeviceMcp,
    PlatformSysroot, PlatformToolchain,
};

/// Serialize a platform definition into the registry JSON structure the knowledge
/// crate stores as a `Platform` node.
pub fn platform_to_registry_json(p: &Platform) -> serde_json::Value {
    let mut props = serde_json::Map::new();
    let str_list = |v: &[String]| v.iter().map(|s| serde_json::json!(s)).collect::<Vec<_>>();

    props.insert("os".into(), serde_json::json!(p.os));
    // The display name. The store keeps the node's own `name` as the entry's id — that is what a
    // lookup and a relationship key on — so the label a person reads rides as a property of its
    // own; without it a graph-sourced entry would come back named `m5stack-core-s3`.
    props.insert("display_name".into(), serde_json::json!(p.name));
    props.insert(
        "cpu_family".into(),
        serde_json::json!(p.architecture.cpu_family),
    );
    props.insert("cpu".into(), serde_json::json!(p.architecture.cpu));
    props.insert("endian".into(), serde_json::json!(p.architecture.endian));
    props.insert(
        "target_triple".into(),
        serde_json::json!(p.architecture.target_triple),
    );
    if let Some(m) = &p.architecture.march {
        props.insert("march".into(), serde_json::json!(m));
    }
    props.insert("c_compiler".into(), serde_json::json!(p.toolchain.c));
    props.insert("cpp_compiler".into(), serde_json::json!(p.toolchain.cpp));
    props.insert("ar".into(), serde_json::json!(p.toolchain.ar));
    props.insert("strip".into(), serde_json::json!(p.toolchain.strip));
    if let Some(ld) = &p.toolchain.ld {
        props.insert("ld".into(), serde_json::json!(ld));
    }
    if let Some(pkg) = &p.toolchain.pkgconfig {
        props.insert("pkgconfig".into(), serde_json::json!(pkg));
    }
    props.insert(
        "c_args_extra".into(),
        serde_json::json!(str_list(&p.toolchain.c_args_extra)),
    );
    props.insert(
        "cpp_args_extra".into(),
        serde_json::json!(str_list(&p.toolchain.cpp_args_extra)),
    );
    props.insert(
        "linker_args_extra".into(),
        serde_json::json!(str_list(&p.toolchain.linker_args_extra)),
    );
    props.insert(
        "needs_exe_wrapper".into(),
        serde_json::json!(p.toolchain.needs_exe_wrapper),
    );
    props.insert("sysroot_root".into(), serde_json::json!(p.sysroot.root));
    props.insert(
        "sysroot_lib_dirs".into(),
        serde_json::json!(str_list(&p.sysroot.lib_dirs)),
    );
    props.insert(
        "sysroot_include_dirs".into(),
        serde_json::json!(str_list(&p.sysroot.include_dirs)),
    );
    props.insert(
        "sysroot_pkg_config_libdir".into(),
        serde_json::json!(str_list(&p.sysroot.pkg_config_libdir)),
    );

    // Device access (`device:` in the YAML) — optional on-hardware endpoint.
    if let Some(device) = &p.device {
        if let Some(mcp) = &device.mcp {
            props.insert("device_mcp_url".into(), serde_json::json!(mcp.url));
            if let Some(token) = &mcp.token {
                props.insert("device_mcp_token".into(), serde_json::json!(token));
            }
        }
        if let Some(deploy) = &device.deploy {
            props.insert("device_deploy_dest".into(), serde_json::json!(deploy.dest));
        }
    }

    // Board family — optional, so a Linux cross-target carries none and its stored structure is
    // unchanged.
    if let Some(family) = &p.family {
        props.insert("family".into(), serde_json::json!(family));
    }

    // The hints the implementation prompt reads, each carrying the origin it came from: a list of
    // `{ text, source?, confirmed }` records. The wizard reads them from the platform, so they are
    // persisted like any other field rather than left to a second parse of the YAML.
    if let Some(hints) = &p.library_hints {
        props.insert("library_hints".into(), serde_json::json!(hints));
    }
    // The board's chip travels with it, so a graph round-trip cannot lose the
    // declaration and silently fall back to deriving one.
    if let Some(chip) = &p.chip {
        props.insert("chip".into(), serde_json::json!(chip));
    }
    // The board's BSP — a name as its SDK writes it (`m5stack_core_s3`), a managed component.
    // Board-scoped, so it travels with the board.
    if let Some(bsp) = &p.bsp {
        props.insert("bsp".into(), serde_json::json!(bsp));
    }
    // The board's picture — a filename resolved against the board YAML's directory, or an URL.
    // Board-scoped, like the BSP: it is this board's face, not the chip's.
    if let Some(image) = &p.image {
        props.insert("image".into(), serde_json::json!(image));
    }
    // The capability blocks — the trees `capability_blocks_in` used to re-read from the YAML.
    // Carried on the node so the graph is the record, not a projection of the file.
    if let Some(blocks) = &p.blocks {
        props.insert("blocks".into(), blocks.clone());
    }
    // Structured provenance — where each fact was captured from.
    if let Some(provenance) = &p.provenance {
        props.insert(
            "provenance".into(),
            serde_json::to_value(provenance).unwrap_or(serde_json::Value::Null),
        );
    }

    serde_json::json!({
        "id": p.id,
        "name": p.name,
        "properties": props,
    })
}

/// A platform as the **write payload**: the registry JSON (the typed props) with the entry's
/// capability blocks attached, **flattened** for the graph writer.
///
/// The seeder lives in `spire-core`, which does not depend on this crate, so it cannot walk the
/// registry's trees; it consumes the flattened structure
/// [`crate::capability_vocabulary::seeder_input`] produces — `capabilities` as node names,
/// `realizes`/`carries` as edge lists, `pins` passed through. Attaching the *raw* blocks instead
/// would compile and read fine on this side while the other side found no array to iterate, seeding
/// platform nodes and **no capabilities at all** — which is why this is a function with a test
/// rather than three lines inside a write.
///
/// The blocks come from the entry itself ([`Platform::blocks`]) and nowhere else: there is no file
/// to fall back to, so a `Platform` that declares nothing is a platform with no capabilities.
pub fn platform_seed_payload(p: &Platform) -> serde_json::Value {
    let mut node = platform_to_registry_json(p);
    if let Some(blocks) = &p.blocks {
        node["capability_blocks"] = crate::capability_vocabulary::seeder_input(blocks);
    }
    node
}

#[cfg(test)]
mod capability_block_tests {
    use super::*;

    /// A board declaring nothing produces the registry JSON and no `capability_blocks` at all: the
    /// flattened block list is omitted rather than written empty, so "declares nothing" stays
    /// distinguishable from "declares something empty".
    #[test]
    fn a_platform_declaring_no_blocks_carries_none() {
        let platform = Platform {
            id: "plain".into(),
            name: "Plain".into(),
            os: "linux".into(),
            architecture: PlatformArchitecture::default(),
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: None,
            chip: None,
            bsp: None,
            image: None,
            library_hints: None,
            provenance: None,
            blocks: None,
        };
        assert!(
            platform_seed_payload(&platform).get("capability_blocks").is_none(),
            "nothing declared, nothing attached"
        );
    }

    /// The payload carries the blocks **flattened** into the structure `spire-core`'s writer
    /// consumes — `capabilities` as names, `realizes`/`carries`/`devices` as edge/part lists — never
    /// the raw tree. A raw tree compiles and reads fine on this side while the writer finds no array
    /// to iterate, seeding platform nodes and no capability nodes or edges at all; this is the test
    /// that pins the handoff.
    #[test]
    fn the_write_payload_flattens_the_blocks_the_writer_consumes() {
        let board = Platform {
            id: "board".into(),
            name: "Board".into(),
            os: "esp-idf".into(),
            architecture: PlatformArchitecture::default(),
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: None,
            chip: Some("esp32p4".into()),
            bsp: None,
            image: None,
            library_hints: None,
            provenance: None,
            blocks: Some(serde_json::json!({
                "realized": { "media": { "camera": { "interface": "mipi-csi", "via": "esp32p4" } } },
                "devices": { "display": { "role": "media.camera", "part": "GC0308", "bus": "camera" } },
                "companions": [{ "chip": "esp32c5", "role": "radio" }]
            })),
        };
        let payload = platform_seed_payload(&board);
        let blocks = payload
            .get("capability_blocks")
            .expect("the board declares something");

        assert!(
            blocks["capabilities"].is_array(),
            "the writer iterates an array of names: {blocks}"
        );
        assert_eq!(blocks["capabilities"], serde_json::json!(["media.camera"]));
        assert_eq!(blocks["realizes"][0]["capability"], "media.camera");
        assert_eq!(blocks["realizes"][0]["properties"]["via"], "esp32p4");
        assert_eq!(blocks["carries"][0]["chip"], "esp32c5");
        // A device travels flattened too: the name, the `roles` capabilities it is, and the rest as
        // edge properties — never the raw mapping with `role` still inside it.
        assert_eq!(blocks["devices"][0]["device"], "display");
        assert_eq!(
            blocks["devices"][0]["roles"],
            serde_json::json!(["media.camera"]),
            "a bare `role:` is normalized to a one-role list, the structure the writer iterates"
        );
        assert_eq!(blocks["devices"][0]["properties"]["part"], "GC0308");
        assert!(
            blocks["devices"][0]["properties"].get("role").is_none()
                && blocks["devices"][0]["properties"].get("roles").is_none(),
            "the role is the edge's endpoint, not also a property: {blocks}"
        );
        assert!(
            blocks.get("realized").is_none() && blocks.get("companions").is_none(),
            "the raw keys must not travel: the writer reads `realizes`/`carries`: {blocks}"
        );
    }
}

/// Rebuild a `crate::platform::Platform` from the generic registry JSON node the knowledge crate
/// returns for `Platform` nodes — the inverse of [`platform_to_registry_json`], carrying the
/// capability blocks and the structured provenance back out of the node's properties.
pub fn platform_json_to_spire(node: &serde_json::Value) -> Option<Platform> {
    let id = node.get("id")?.as_str()?.to_string();
    let props = node.get("properties").and_then(|v| v.as_object())?;
    // The node's `name` is its id; the label a person reads rides `display_name` (written by
    // `platform_to_registry_json`), falling back to the node name for a node stored before the
    // label was a property.
    let name = props
        .get("display_name")
        .and_then(|v| v.as_str())
        .or_else(|| node.get("name").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let get_str = |k: &str| {
        props
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let get_opt = |k: &str| props.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    let get_list = |k: &str| {
        props
            .get(k)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    Some(Platform {
        id,
        name,
        os: get_str("os"),
        architecture: PlatformArchitecture {
            cpu_family: get_str("cpu_family"),
            cpu: get_str("cpu"),
            endian: get_str("endian"),
            target_triple: get_str("target_triple"),
            march: get_opt("march"),
        },
        toolchain: PlatformToolchain {
            c: get_str("c_compiler"),
            cpp: get_str("cpp_compiler"),
            ar: get_str("ar"),
            strip: get_str("strip"),
            ld: get_opt("ld"),
            pkgconfig: get_opt("pkgconfig"),
            c_args_extra: get_list("c_args_extra"),
            cpp_args_extra: get_list("cpp_args_extra"),
            linker_args_extra: get_list("linker_args_extra"),
            needs_exe_wrapper: props
                .get("needs_exe_wrapper")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        },
        sysroot: PlatformSysroot {
            root: get_str("sysroot_root"),
            lib_dirs: get_list("sysroot_lib_dirs"),
            include_dirs: get_list("sysroot_include_dirs"),
            pkg_config_libdir: get_list("sysroot_pkg_config_libdir"),
        },
        device: {
            let mcp_url = get_str("device_mcp_url");
            let deploy_dest = get_str("device_deploy_dest");
            let mcp = (!mcp_url.trim().is_empty()).then(|| PlatformDeviceMcp {
                url: mcp_url,
                token: get_opt("device_mcp_token"),
            });
            let deploy =
                (!deploy_dest.trim().is_empty()).then_some(PlatformDeploy { dest: deploy_dest });
            if mcp.is_none() && deploy.is_none() {
                None
            } else {
                Some(PlatformDevice { mcp, deploy })
            }
        },
        family: get_opt("family"),
        chip: get_opt("chip"),
        // The board's BSP name — absent when the board names none, which is the "we generate our own
        // backend" case rather than an empty name.
        bsp: get_opt("bsp"),
        image: get_opt("image"),
        // The hints ride the node as a list of records; a node written before that (or a catalogue
        // file in the block-scalar spelling) reads through the same door, so the graph and the file
        // say the same thing (`LibraryHint::from_value`).
        library_hints: props
            .get("library_hints")
            .and_then(crate::platform::LibraryHint::from_value),
        // The capability blocks and structured provenance ride on the node's properties as JSON
        // values, so the whole entry survives the graph boundary that used to drop the blocks.
        blocks: props.get("blocks").cloned(),
        provenance: props
            .get("provenance")
            .and_then(|v| serde_json::from_value::<crate::platform::Provenance>(v.clone()).ok()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{Platform, PlatformArchitecture, PlatformSysroot, PlatformToolchain};

    /// An embedded variant, as the struct a capture produces.
    fn esp32c6() -> Platform {
        Platform {
            id: "esp32c6".into(),
            name: "ESP32-C6".into(),
            os: "esp-idf".into(),
            architecture: PlatformArchitecture {
                cpu_family: "riscv".into(),
                cpu: "esp32c6".into(),
                endian: "little".into(),
                target_triple: "riscv32imac-esp-espidf".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: Some("esp32".into()),
            chip: None,
            bsp: None,
            image: None,
            library_hints: Some(vec![crate::platform::LibraryHint {
                text: "Xtensa ESP32-C6 via ESP-IDF; the BSP brings up the display.".into(),
                source: Some("https://docs.espressif.com/esp32c6".into()),
                confirmed: true,
            }]),
            provenance: None,
            blocks: None,
        }
    }

    fn rpi5() -> Platform {
        Platform {
            id: "rpi5".into(),
            name: "Raspberry Pi 5".into(),
            os: "linux".into(),
            architecture: PlatformArchitecture {
                cpu_family: "aarch64".into(),
                cpu: "armv8-a".into(),
                endian: "little".into(),
                target_triple: "aarch64-linux-gnu".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: None,
            chip: None,
            bsp: None,
            image: None,
            library_hints: None,
            provenance: None,
            blocks: None,
        }
    }

    /// The codec is the graph boundary: anything it drops, the rest of the app cannot see.
    /// A variant's family and library hints must survive the trip BOTH ways, stored as
    /// individual typed properties — never a nested JSON fragment, per this module's rule.
    #[test]
    fn an_esp32_variant_round_trips_through_the_registry_structure() {
        let json = platform_to_registry_json(&esp32c6());
        let props = json.get("properties").expect("properties");

        assert_eq!(props.get("family").expect("family"), "esp32");
        assert!(
            props
                .as_object()
                .expect("an object")
                .values()
                .all(|v| !v.is_object()),
            "individual typed properties, not a blob: {props}"
        );
        assert_eq!(
            props.get("library_hints").expect("library hints")[0]["text"],
            "Xtensa ESP32-C6 via ESP-IDF; the BSP brings up the display."
        );

        let back = platform_json_to_spire(&json).expect("round trip");
        assert_eq!(back.family.as_deref(), Some("esp32"));
        assert_eq!(
            back.library_hints.as_deref(),
            esp32c6().library_hints.as_deref(),
            "the hint travels with its origin, or the claim it makes cannot be traced"
        );
    }

    /// A node written before the hint was a record — a bare prose string on the property — reads
    /// back as the lines it stated, with no origin invented for it.
    #[test]
    fn a_prose_hint_property_reads_back_as_lines_with_no_origin() {
        let mut json = platform_to_registry_json(&esp32c6());
        json["properties"]["library_hints"] = serde_json::json!("- first line\n- second line\n");
        let back = platform_json_to_spire(&json).expect("round trip");
        let hints = back.library_hints.as_deref().expect("the hints read back");
        assert_eq!(hints.len(), 2, "{hints:?}");
        assert_eq!(hints[1].text, "- second line");
        assert!(
            hints.iter().all(|h| h.source.is_none() && !h.confirmed),
            "a block scalar stated no origin, so none is claimed for it"
        );
    }

    /// The board's BSP is **board-scoped**, so it must survive the graph. It is a name as the
    /// vendor's SDK writes it — a managed component, not a crate.
    #[test]
    fn a_board_bsp_round_trips_through_the_registry_structure() {
        let mut board = rpi5();
        board.bsp = Some("m5stack_core_s3".into());

        let json = platform_to_registry_json(&board);
        let props = json.get("properties").expect("properties");
        assert_eq!(props.get("bsp").expect("bsp"), "m5stack_core_s3");

        let back = platform_json_to_spire(&json).expect("round trip");
        assert_eq!(back.bsp.as_deref(), Some("m5stack_core_s3"));
    }

    /// A platform naming no BSP stores none — "we generate our backend" has to stay
    /// distinguishable from a board pointing at someone else's.
    #[test]
    fn a_platform_without_a_bsp_stores_no_bsp_properties() {
        let json = platform_to_registry_json(&rpi5());
        let props = json.get("properties").expect("properties");
        assert!(props.get("bsp").is_none(), "{props}");

        let back = platform_json_to_spire(&json).expect("round trip");
        assert!(back.bsp.is_none(), "no BSP is not an empty BSP");
    }

    /// A platform with no embedded facts carries none of them, so the structure the existing
    /// registry already holds is unchanged by this work — which is what makes it safe to land.
    #[test]
    fn a_c_platform_stores_no_embeddable_properties() {
        let json = platform_to_registry_json(&rpi5());
        let props = json.get("properties").expect("properties");
        assert!(props.get("family").is_none(), "{props}");
        assert!(props.get("library_hints").is_none(), "{props}");

        let back = platform_json_to_spire(&json).expect("round trip");
        assert!(back.family.is_none(), "no family is not a blank family");
        assert!(
            back.library_hints.is_none(),
            "no hints is not an empty hint"
        );
    }

    /// The board's picture is board-scoped like its BSP: what a board looks like is not a fact about
    /// its silicon, and the detail pane reads it off the platform rather than re-parsing the YAML.
    #[test]
    fn a_board_picture_round_trips_through_the_registry_structure() {
        let mut board = rpi5();
        board.image = Some("/home/me/.spire/spire-esp32/boards/rpi5.png".into());

        let json = platform_to_registry_json(&board);
        let props = json.get("properties").expect("properties");
        assert_eq!(
            props.get("image").expect("image"),
            "/home/me/.spire/spire-esp32/boards/rpi5.png"
        );

        let back = platform_json_to_spire(&json).expect("round trip");
        assert_eq!(
            back.image.as_deref(),
            Some("/home/me/.spire/spire-esp32/boards/rpi5.png")
        );
    }

    /// The store keeps a node's own `name` as the entry's id, so the label a person reads rides
    /// `display_name`: a graph-sourced entry must come back named `Raspberry Pi 5`, never `rpi5`.
    #[test]
    fn the_display_name_round_trips_as_a_property_not_the_node_name() {
        let board = rpi5();
        let json = platform_to_registry_json(&board);
        assert_eq!(
            json["properties"]["display_name"], "Raspberry Pi 5",
            "the label travels on the node"
        );

        // As `GetPlatforms` returns it: the node's own name is the id.
        let node = serde_json::json!({
            "id": json["id"],
            "name": json["id"],
            "properties": json["properties"],
        });
        let back = platform_json_to_spire(&node).expect("round trip");
        assert_eq!(back.name, "Raspberry Pi 5");
        assert_eq!(back.id, "rpi5");
    }

    /// The **capability blocks** and **structured provenance** are the two things the flat property
    /// map could not carry and the old reader re-parsed out of the YAML. They must survive the graph
    /// boundary in both directions now, or a persisted entry loses its wiring and its origins.
    #[test]
    fn capability_blocks_and_provenance_round_trip_through_the_registry_structure() {
        let mut board = rpi5();
        board.blocks = Some(serde_json::json!({
            "pins": { "i2c": { "sda": "GPIO7", "scl": "GPIO8" } },
            "realized": { "media": { "camera": { "interface": "mipi-csi" } } }
        }));
        board.provenance = Some(
            [(
                "pins.i2c.sda".to_string(),
                crate::platform::ProvenanceEntry {
                    source: Some("https://example.com/pinout".into()),
                    confirmed: true,
                },
            )]
            .into_iter()
            .collect(),
        );

        let json = platform_to_registry_json(&board);
        let props = json.get("properties").expect("properties");
        assert_eq!(
            props["blocks"]["pins"]["i2c"]["sda"], "GPIO7",
            "the capability tree travels on the node"
        );
        assert_eq!(
            props["provenance"]["pins.i2c.sda"]["confirmed"], true,
            "the provenance travels on the node"
        );

        let back = platform_json_to_spire(&json).expect("round trip");
        assert_eq!(
            back.blocks, board.blocks,
            "the capability blocks survive the graph boundary"
        );
        assert_eq!(
            back.provenance, board.provenance,
            "the structured provenance survives the graph boundary"
        );
    }
}
