//! An image's item tables (`iloc`, `iref`) and its colour box as a file states
//! them, through the public decode API. None may make the decoder allocate what
//! the box does not hold, panic on a size it states, or misread a flag. The
//! `iref` encoder refuses a reference its 16-bit count cannot hold.
//!
//! An `iloc` whose offset, length and index sizes are all 0 made each extent
//! cost no input bytes and 24 bytes of memory: an 8-byte item record stating
//! 65535 extents allocated 1.5 MiB, and a 0.5 MB `iloc` about 100 GB, which
//! aborted the process inside `Meta::decode` (an allocation failure is an
//! abort, which neither `catch_unwind` nor a skipped malformed box stops). Every
//! input here is built in memory, and each is small enough that a broken bound
//! would cost a few MB and fail an assertion, never the process.

use mp4_atom::{
    Colr, Decode, Encode, Error, FourCC, Hdlr, Iloc, Iref, ItemLocation, ItemLocationExtent, Meta,
    Reference,
};

/// A box of `kind` around `body`.
fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// A full box of `kind` and `version` (flags 0) around `body`.
fn full_box(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    boxed(kind, &[&[version, 0, 0, 0][..], body].concat())
}

/// An `iloc` of `version` whose offset, length, base offset and index sizes
/// are all 0, stating `items` items of `extent_count` extents each. An item's
/// record is then its fixed fields alone (6 bytes in version 0, 8 in 1, 10 in
/// 2), and its extents cost no bytes.
fn zero_width_iloc(version: u8, items: u16, extent_count: u16) -> Vec<u8> {
    let mut body = vec![0x00, 0x00];
    match version {
        2 => body.extend_from_slice(&u32::from(items).to_be_bytes()),
        _ => body.extend_from_slice(&items.to_be_bytes()),
    }
    for id in 1..=items {
        match version {
            2 => body.extend_from_slice(&u32::from(id).to_be_bytes()),
            _ => body.extend_from_slice(&id.to_be_bytes()),
        }
        if version != 0 {
            body.extend_from_slice(&[0, 0]); // construction_method 0
        }
        body.extend_from_slice(&[0, 0]); // data_reference_index
        body.extend_from_slice(&extent_count.to_be_bytes());
    }
    full_box(b"iloc", version, &body)
}

fn decode<T: Decode>(bytes: &[u8]) -> Result<T, Error> {
    T::decode(&mut &bytes[..])
}

/// The error `bytes` is refused with.
fn refused<T: Decode + std::fmt::Debug>(bytes: &[u8]) -> Error {
    decode::<T>(bytes).expect_err("refused")
}

// ── iloc ─────────────────────────────────────────────────────────────────────

/// An extent with no fields reads as index 0, offset 0 and length 0: the
/// referenced data from the item's base offset (0 here) to its end. More than
/// one in an item is that extent again, and is refused before anything is
/// allocated for them, in every version.
#[test]
fn repeated_zero_width_extents_are_refused() {
    for version in 0..=2 {
        for extent_count in [2, 65535] {
            let err = refused::<Iloc>(&zero_width_iloc(version, 1, extent_count));
            assert!(
                matches!(err, Error::InvalidSize),
                "version {version}, {extent_count} extents: {err:?}"
            );
        }
    }
}

/// One extent with no fields per item, or none, is a well-formed table.
#[test]
fn one_zero_width_extent_is_the_whole_source() {
    let whole = ItemLocationExtent {
        item_reference_index: 0,
        offset: 0,
        length: 0,
    };
    for version in 0..=2 {
        let iloc = decode::<Iloc>(&zero_width_iloc(version, 3, 1)).expect("one extent per item");
        assert_eq!(iloc.item_locations.len(), 3, "version {version}");
        for (location, id) in iloc.item_locations.iter().zip(1..) {
            assert_eq!(location.item_id, id);
            assert_eq!(
                location.extents,
                std::slice::from_ref(&whole),
                "version {version}"
            );
        }
        let iloc = decode::<Iloc>(&zero_width_iloc(version, 2, 0)).expect("no extent");
        assert!(iloc.item_locations.iter().all(|l| l.extents.is_empty()));
    }
}

/// The encoder writes extent offsets and lengths 4 bytes wide at least, so an
/// item of several all-zero extents takes bytes for each and round-trips: it
/// never writes the repeated zero-width extents the decoder refuses.
#[test]
fn an_item_of_all_zero_extents_round_trips() {
    let zero = ItemLocationExtent {
        item_reference_index: 0,
        offset: 0,
        length: 0,
    };
    let iloc = Iloc {
        item_locations: vec![ItemLocation {
            item_id: 1,
            construction_method: 0,
            data_reference_index: 0,
            base_offset: 0,
            extents: vec![zero.clone(), zero],
        }],
    };
    let mut bytes = Vec::new();
    iloc.encode(&mut bytes).unwrap();
    // The sizes after the header, version and flags: 32-bit offsets and
    // lengths, no base offset and no index.
    assert_eq!(bytes[12..14], [0x44, 0x00]);
    assert_eq!(decode::<Iloc>(&bytes).expect("round trip"), iloc);
}

/// An item stating more extents than its box holds is refused before the table
/// is allocated: one 8-byte extent present of the 65535 stated.
#[test]
fn an_extent_table_longer_than_its_box_is_refused() {
    let mut body = vec![0x44, 0x00]; // 32-bit offsets and lengths
    body.extend_from_slice(&1u16.to_be_bytes()); // item_count
    body.extend_from_slice(&1u16.to_be_bytes()); // item_ID
    body.extend_from_slice(&0u16.to_be_bytes()); // data_reference_index
    body.extend_from_slice(&65535u16.to_be_bytes()); // extent_count
    body.extend_from_slice(&[0, 0, 0, 16, 0, 0, 0, 4]);
    let err = refused::<Iloc>(&full_box(b"iloc", 0, &body));
    assert!(
        matches!(err, Error::OverDecode(kind) if kind == FourCC::new(b"iloc")),
        "{err:?}"
    );
}

/// Each field size is 0, 4 or 8 (ISO/IEC 14496-12 §8.11.3.3), read once from
/// the box's first bytes: a table of no items with another size is refused
/// too. Version 0's `index_size` nibble is reserved, so any value passes there.
#[test]
fn a_field_size_other_than_0_4_or_8_is_refused() {
    for nibble in (1..16u8).filter(|n| ![4, 8].contains(n)) {
        for (version, sizes) in [
            (0, [nibble << 4, 0]),
            (0, [nibble, 0]),
            (0, [0, nibble << 4]),
            (1, [0, nibble]),
            (2, [0, nibble]),
        ] {
            let count: &[u8] = if version == 2 { &[0; 4] } else { &[0; 2] };
            let iloc = full_box(b"iloc", version, &[&sizes[..], count].concat());
            assert!(
                matches!(decode::<Iloc>(&iloc), Err(Error::Reserved)),
                "version {version}, sizes {sizes:02x?}"
            );
        }
        let reserved = full_box(b"iloc", 0, &[0, nibble, 0, 0]);
        assert!(
            decode::<Iloc>(&reserved).is_ok(),
            "version 0's reserved nibble {nibble}"
        );
    }
}

/// The route that aborted: a `meta` holding such an `iloc` (an image's
/// top-level `meta`, a movie's or a track's) is refused with the `iloc`'s
/// error.
#[test]
fn a_meta_holding_repeated_zero_width_extents_is_refused() {
    let mut hdlr = Vec::new();
    Hdlr {
        handler: FourCC::new(b"pict"),
        ..Default::default()
    }
    .encode(&mut hdlr)
    .unwrap();
    let meta = full_box(b"meta", 0, &[hdlr, zero_width_iloc(1, 2, 65535)].concat());
    let err = refused::<Meta>(&meta);
    assert!(matches!(err, Error::InvalidSize), "{err:?}");
}

// ── iref ─────────────────────────────────────────────────────────────────────

/// A `dimg` reference box of `size` bytes in all, stating `count` IDs and
/// holding `ids`, 16 bits each in version 0 and 32 in version 1.
fn dimg(version: u8, size: u32, count: u16, ids: &[u32]) -> Vec<u8> {
    let mut out = size.to_be_bytes().to_vec();
    out.extend_from_slice(b"dimg");
    for (i, id) in std::iter::once(&1).chain(ids).enumerate() {
        match version {
            0 => out.extend_from_slice(&(*id as u16).to_be_bytes()),
            _ => out.extend_from_slice(&id.to_be_bytes()),
        }
        if i == 0 {
            out.extend_from_slice(&count.to_be_bytes());
        }
    }
    out
}

/// A reference box stating more bytes than the `iref` holds overruns it, as a
/// child past its parent does: the bytes left were reduced by its size
/// unchecked, which panicked a debug build and wrapped in a release one. A size
/// smaller than the box's own header is invalid, as for any box.
#[test]
fn a_reference_box_stating_more_than_the_iref_holds_is_refused() {
    for version in [0, 1] {
        let refused_at = |size| {
            refused::<Iref>(&full_box(
                b"iref",
                version,
                &dimg(version, size, 2, &[2, 3]),
            ))
        };
        let err = refused_at(256);
        assert!(
            matches!(err, Error::OverDecode(k) if k == FourCC::new(b"iref")),
            "version {version}, size 256: {err:?}"
        );
        let err = refused_at(4);
        assert!(
            matches!(err, Error::InvalidSize),
            "version {version}, size 4: {err:?}"
        );
    }
}

/// A reference box holds exactly the IDs its count states: a count past its
/// box, or a box larger than its count, is refused, where it was read on into
/// the next reference (or past it).
#[test]
fn a_reference_whose_count_disagrees_with_its_box_is_refused() {
    let kind = FourCC::new(b"dimg");
    for version in [0, 1] {
        let id = if version == 0 { 2 } else { 4 };
        let holds_two = 8 + id + 2 + 2 * id;
        let short = [
            dimg(version, holds_two, 3, &[2, 3]),
            dimg(version, holds_two, 2, &[4, 5]),
        ]
        .concat();
        let err = refused::<Iref>(&full_box(b"iref", version, &short));
        assert!(
            matches!(err, Error::OverDecode(k) if k == kind),
            "version {version}, a count past its box: {err:?}"
        );
        let long = dimg(version, holds_two + id, 2, &[2, 3, 4]);
        let err = refused::<Iref>(&full_box(b"iref", version, &long));
        assert!(
            matches!(err, Error::UnderDecode(k) if k == kind),
            "version {version}, a box past its count: {err:?}"
        );
        // A box that ends after its `from_item_ID`, before `reference_count`.
        let cut = dimg(version, 8 + id, 0, &[]);
        let err = refused::<Iref>(&full_box(b"iref", version, &cut));
        assert!(
            matches!(err, Error::OverDecode(k) if k == kind),
            "version {version}, a box too short for its fields: {err:?}"
        );
    }
}

fn reference(kind: &[u8; 4], from_item_id: u32, to_item_ids: &[u32]) -> Reference {
    Reference {
        reference_type: FourCC::new(kind),
        from_item_id,
        to_item_ids: to_item_ids.to_vec(),
    }
}

/// References round-trip in both versions, and a reference box in the 64-bit
/// `largesize` form decodes as any box does.
#[test]
fn references_decode_within_their_boxes() {
    for references in [
        vec![
            reference(b"dimg", 1, &[2, 3, 4]),
            reference(b"auxl", 5, &[1]),
        ],
        vec![
            reference(b"dimg", 1, &[2, 70_000]),
            reference(b"cdsc", 70_001, &[1]),
        ],
    ] {
        let iref = Iref { references };
        let mut bytes = Vec::new();
        iref.encode(&mut bytes).unwrap();
        assert_eq!(decode::<Iref>(&bytes).expect("round trip"), iref);
    }

    let mut large = 1u32.to_be_bytes().to_vec();
    large.extend_from_slice(b"thmb");
    large.extend_from_slice(&22u64.to_be_bytes());
    large.extend_from_slice(&[0, 2, 0, 1, 0, 1]); // from 2, one reference, to 1
    let iref = decode::<Iref>(&full_box(b"iref", 0, &large)).expect("a largesize reference box");
    assert_eq!(iref.references, [reference(b"thmb", 2, &[1])]);
}

/// `reference_count` is 16 bits wide in both versions: a reference of 65535
/// IDs round-trips, and one of more is refused, where its count was written
/// wrapped after every ID (a box no decoder reads back).
#[test]
fn a_reference_of_more_ids_than_its_count_holds_is_too_large() {
    let (most, too_many) = (vec![2; 65535], vec![2; 65536]);
    // Version 0's 16-bit IDs, then version 1's 32-bit ones (70000 needs them).
    for from_item_id in [1, 70_000] {
        let iref = Iref {
            references: vec![reference(b"dimg", from_item_id, &most)],
        };
        let mut bytes = Vec::new();
        iref.encode(&mut bytes).unwrap();
        assert_eq!(decode::<Iref>(&bytes).expect("65535 IDs"), iref);
        let iref = Iref {
            references: vec![reference(b"dimg", from_item_id, &too_many)],
        };
        let err = iref.encode(&mut Vec::new()).expect_err("65536 IDs");
        assert!(
            matches!(err, Error::TooLarge(k) if k == FourCC::new(b"iref")),
            "from {from_item_id}: {err:?}"
        );
    }
}

// ── colr ─────────────────────────────────────────────────────────────────────

/// `nclx`'s `full_range_flag` is its byte's top bit, the 7 below it reserved:
/// a writer that sets them did read as limited range.
#[test]
fn nclx_full_range_flag_is_the_top_bit() {
    for (byte, full_range_flag) in [
        (0x00, false),
        (0x7F, false),
        (0x80, true),
        (0xFF, true),
        (0x81, true),
    ] {
        let colr = boxed(b"colr", &[b'n', b'c', b'l', b'x', 0, 1, 0, 1, 0, 1, byte]);
        assert_eq!(
            decode::<Colr>(&colr).expect("an nclx colr"),
            Colr::Nclx {
                colour_primaries: 1,
                transfer_characteristics: 1,
                matrix_coefficients: 1,
                full_range_flag,
            },
            "flag byte {byte:#04x}"
        );
    }
}
