use crate::*;

// ItemInformationBox. ISO/IEC 14496-12:2022 Section 8.11.3
// This is used to work out where the items are

ext! {
    name: Iloc,
    versions: [0, 1, 2],
    flags: {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ItemLocationExtent {
    pub item_reference_index: u64,
    pub offset: u64,
    pub length: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ItemLocation {
    pub item_id: u32,
    pub construction_method: u8, // enum?
    pub data_reference_index: u16,
    pub base_offset: u64,
    pub extents: Vec<ItemLocationExtent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Iloc {
    pub item_locations: Vec<ItemLocation>,
}

/// The width of one of the box's variable-width fields, from its 4-bit size:
/// 0, 4 or 8 bytes (ISO/IEC 14496-12 §8.11.3.3). A field of width 0 is absent
/// and reads as 0. Widths order from narrowest to widest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FieldSize {
    Absent,
    U32,
    U64,
}

impl FieldSize {
    fn new(nibble: u8) -> Result<Self> {
        match nibble {
            0 => Ok(Self::Absent),
            4 => Ok(Self::U32),
            8 => Ok(Self::U64),
            _ => Err(Error::Reserved),
        }
    }

    /// The narrowest width that holds every value up to `max`.
    fn for_max(max: u64) -> Self {
        match u32::try_from(max) {
            Ok(0) => Self::Absent,
            Ok(_) => Self::U32,
            Err(_) => Self::U64,
        }
    }

    fn len(self) -> usize {
        match self {
            Self::Absent => 0,
            Self::U32 => 4,
            Self::U64 => 8,
        }
    }

    fn decode<B: Buf>(self, buf: &mut B) -> Result<u64> {
        match self {
            Self::Absent => Ok(0),
            Self::U32 => u32::decode(buf).map(u64::from),
            Self::U64 => u64::decode(buf),
        }
    }

    /// Writes `value` in this width: `TooLarge` when it does not fit.
    fn encode<B: BufMut>(self, value: u64, buf: &mut B) -> Result<()> {
        match self {
            Self::Absent if value == 0 => Ok(()),
            Self::Absent => Err(Error::TooLarge(Iloc::KIND)),
            Self::U32 => u32::try_from(value)
                .map_err(|_| Error::TooLarge(Iloc::KIND))?
                .encode(buf),
            Self::U64 => value.encode(buf),
        }
    }
}

impl AtomExt for Iloc {
    type Ext = IlocExt;

    const KIND_EXT: FourCC = FourCC::new(b"iloc");

    fn decode_body_ext<B: Buf>(buf: &mut B, ext: IlocExt) -> Result<Self> {
        // Versions 1 and 2 add `index_size` (the low nibble of the second byte,
        // reserved in version 0) and each item's `construction_method`; version
        // 2 widens `item_count` and `item_ID` to 32 bits.
        let indexed = ext.version != IlocVersion::V0;
        let wide = ext.version == IlocVersion::V2;
        let sizes0 = u8::decode(buf)?;
        let sizes1 = u8::decode(buf)?;
        let offset_size = FieldSize::new(sizes0 >> 4)?;
        let length_size = FieldSize::new(sizes0 & 0x0F)?;
        let base_offset_size = FieldSize::new(sizes1 >> 4)?;
        let index_size = if indexed {
            FieldSize::new(sizes1 & 0x0F)?
        } else {
            FieldSize::Absent
        };
        let extent_len = index_size.len() + offset_size.len() + length_size.len();

        let item_count = if wide {
            u32::decode(buf)? as usize
        } else {
            u16::decode(buf)? as usize
        };
        // An item's record is at least its `item_ID`, `construction_method`,
        // `data_reference_index`, `base_offset` and `extent_count` (an item may
        // have no extent): a count the bytes left cannot hold is refused before
        // the table is allocated.
        let id_len = if wide { 4 } else { 2 };
        let method_len = if indexed { 2 } else { 0 };
        let item_len = id_len + method_len + 2 + base_offset_size.len() + 2;
        if item_count > buf.remaining() / item_len {
            return Err(Error::OutOfBounds);
        }
        let mut item_locations = Vec::with_capacity(item_count);
        for _ in 0..item_count {
            let item_id = if wide {
                u32::decode(buf)?
            } else {
                u16::decode(buf)?.into()
            };
            let construction_method = if indexed {
                (u16::decode(buf)? & 0x0F) as u8
            } else {
                0
            };
            let data_reference_index = u16::decode(buf)?;
            let base_offset = base_offset_size.decode(buf)?;
            let extent_count = usize::from(u16::decode(buf)?);
            // An extent whose fields are all absent costs no bytes: it reads as
            // index 0, offset 0 and length 0, which is the referenced data from
            // the item's `base_offset` to its end. One makes the item that
            // data; more are the same extent again, and would make a few bytes
            // of the box any number of extents in memory.
            if extent_len == 0 && extent_count > 1 {
                return Err(Error::InvalidSize);
            }
            // The extent table is refused before it is allocated when the box
            // cannot hold it.
            if extent_count * extent_len > buf.remaining() {
                return Err(Error::OutOfBounds);
            }
            let mut extents = Vec::with_capacity(extent_count);
            for _ in 0..extent_count {
                extents.push(ItemLocationExtent {
                    item_reference_index: index_size.decode(buf)?,
                    offset: offset_size.decode(buf)?,
                    length: length_size.decode(buf)?,
                });
            }
            item_locations.push(ItemLocation {
                item_id,
                construction_method,
                data_reference_index,
                base_offset,
                extents,
            })
        }
        Ok(Iloc { item_locations })
    }

    fn encode_body_ext<B: BufMut>(&self, buf: &mut B) -> Result<IlocExt> {
        let item_count: u32 = self
            .item_locations
            .len()
            .try_into()
            .map_err(|_| Error::TooLarge(Self::KIND))?;

        let mut needs_version_1 = false;
        let mut needs_version_2 = self.item_locations.len() > u16::MAX as usize;
        let mut max_base_offset = 0u64;
        let mut max_index = 0u64;
        let mut max_offset = 0u64;
        let mut max_length = 0u64;

        for item_location in &self.item_locations {
            if item_location.construction_method > 2 {
                return Err(Error::InvalidSize);
            }
            if item_location.extents.len() > u16::MAX as usize {
                return Err(Error::TooLarge(Self::KIND));
            }

            needs_version_1 |= item_location.construction_method != 0;
            needs_version_2 |= item_location.item_id > u16::MAX as u32;
            max_base_offset = max_base_offset.max(item_location.base_offset);

            for extent in &item_location.extents {
                max_index = max_index.max(extent.item_reference_index);
                max_offset = max_offset.max(extent.offset);
                max_length = max_length.max(extent.length);
            }
        }

        let base_offset_size = FieldSize::for_max(max_base_offset);
        let index_size = FieldSize::for_max(max_index);
        // Offsets and lengths are 4 bytes wide at least: an extent whose fields
        // were all absent would cost no bytes, and the decoder refuses an item
        // of more than one such extent.
        let offset_size = FieldSize::for_max(max_offset).max(FieldSize::U32);
        let length_size = FieldSize::for_max(max_length).max(FieldSize::U32);
        // Version 0 has no `index_size`.
        needs_version_1 |= index_size != FieldSize::Absent;

        let version = if needs_version_2 {
            IlocVersion::V2
        } else if needs_version_1 {
            IlocVersion::V1
        } else {
            IlocVersion::V0
        };

        let size0 = ((offset_size.len() << 4) | length_size.len()) as u8;
        let size1 = ((base_offset_size.len() << 4) | index_size.len()) as u8;
        size0.encode(buf)?;
        size1.encode(buf)?;
        if version == IlocVersion::V0 || version == IlocVersion::V1 {
            u16::try_from(item_count)
                .map_err(|_| Error::TooLarge(Self::KIND))?
                .encode(buf)?;
        } else {
            item_count.encode(buf)?;
        }
        for item_location in &self.item_locations {
            if version == IlocVersion::V0 || version == IlocVersion::V1 {
                u16::try_from(item_location.item_id)
                    .map_err(|_| Error::TooLarge(Self::KIND))?
                    .encode(buf)?;
            } else {
                item_location.item_id.encode(buf)?;
            }
            if version == IlocVersion::V1 || version == IlocVersion::V2 {
                (item_location.construction_method as u16).encode(buf)?
            }
            item_location.data_reference_index.encode(buf)?;
            base_offset_size.encode(item_location.base_offset, buf)?;
            u16::try_from(item_location.extents.len())
                .map_err(|_| Error::TooLarge(Self::KIND))?
                .encode(buf)?;
            for extent in &item_location.extents {
                index_size.encode(extent.item_reference_index, buf)?;
                offset_size.encode(extent.offset, buf)?;
                length_size.encode(extent.length, buf)?;
            }
        }
        Ok(IlocExt { version })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODED_ILOC_LIBAVIF: &[u8] = &[
        0x00, 0x00, 0x00, 0x1e, 0x69, 0x6c, 0x6f, 0x63, 0x00, 0x00, 0x00, 0x00, 0x44, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x38, 0x00, 0x00, 0x00, 0x1a,
    ];

    #[test]
    fn test_iloc_libavif_decode() {
        let buf: &mut std::io::Cursor<&&[u8]> = &mut std::io::Cursor::new(&ENCODED_ILOC_LIBAVIF);

        let iloc: Iloc = Iloc {
            item_locations: vec![ItemLocation {
                item_id: 1,
                construction_method: 0,
                data_reference_index: 0,
                base_offset: 0,
                extents: vec![ItemLocationExtent {
                    item_reference_index: 0,
                    offset: 312,
                    length: 26,
                }],
            }],
        };
        let decoded = Iloc::decode(buf).unwrap();
        assert_eq!(decoded, iloc);
    }

    // Regression for issue #158: out-of-range *_size nibbles (anything
    // outside {0, 4, 8} per ISO/IEC 14496-12 §8.11.3.3) must return
    // Err, not panic.

    #[test]
    fn test_iloc_reserved_base_offset_size() {
        // version=0, flags=0, sizes0=0x00 (offset_size=0, length_size=0),
        // sizes1=0xF0 (base_offset_size=15), item_count=1,
        // item_id=0, data_reference_index=0, then base_offset_size match.
        let body: &[u8] = &[0x00, 0xF0, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];
        let ext = IlocExt {
            version: IlocVersion::V0,
        };
        assert!(matches!(
            Iloc::decode_body_ext(&mut std::io::Cursor::new(body), ext),
            Err(Error::Reserved)
        ));
    }

    #[test]
    fn test_iloc_reserved_index_size() {
        // V1: sizes1 low nibble is index_size. base_offset_size=0,
        // index_size=15. Reach the index_size match by giving an extent.
        let body: &[u8] = &[
            0x00, 0x0F, // sizes0=0, sizes1=0x0F
            0x00, 0x01, // item_count=1
            0x00, 0x00, // item_id
            0x00, 0x00, // construction_method
            0x00, 0x00, // data_reference_index
            // base_offset_size=0 -> no base_offset
            0x00, 0x01, // extent_count=1
        ];
        let ext = IlocExt {
            version: IlocVersion::V1,
        };
        assert!(matches!(
            Iloc::decode_body_ext(&mut std::io::Cursor::new(body), ext),
            Err(Error::Reserved)
        ));
    }

    #[test]
    fn test_iloc_reserved_offset_size() {
        // V0: sizes0 high nibble is offset_size=0xF.
        let body: &[u8] = &[
            0xF0, 0x00, // sizes0=0xF0 (offset_size=15), sizes1=0
            0x00, 0x01, // item_count=1
            0x00, 0x00, // item_id
            0x00, 0x00, // data_reference_index
            0x00, 0x01, // extent_count=1
        ];
        let ext = IlocExt {
            version: IlocVersion::V0,
        };
        assert!(matches!(
            Iloc::decode_body_ext(&mut std::io::Cursor::new(body), ext),
            Err(Error::Reserved)
        ));
    }

    #[test]
    fn test_iloc_reserved_length_size() {
        // V0: sizes0 low nibble is length_size=0xF, offset_size=0
        // so the offset_size arm passes through 0 and reaches length_size.
        let body: &[u8] = &[
            0x0F, 0x00, // sizes0=0x0F (length_size=15), sizes1=0
            0x00, 0x01, // item_count=1
            0x00, 0x00, // item_id
            0x00, 0x00, // data_reference_index
            0x00, 0x01, // extent_count=1
        ];
        let ext = IlocExt {
            version: IlocVersion::V0,
        };
        assert!(matches!(
            Iloc::decode_body_ext(&mut std::io::Cursor::new(body), ext),
            Err(Error::Reserved)
        ));
    }

    #[test]
    fn test_iloc_avif_encode() {
        let iloc: Iloc = Iloc {
            item_locations: vec![ItemLocation {
                item_id: 1,
                construction_method: 0,
                data_reference_index: 0,
                base_offset: 0,
                extents: vec![ItemLocationExtent {
                    item_reference_index: 0,
                    offset: 312,
                    length: 26,
                }],
            }],
        };
        let mut buf = Vec::new();
        iloc.encode(&mut buf).unwrap();

        assert_eq!(buf.as_slice(), ENCODED_ILOC_LIBAVIF);
    }

    #[test]
    fn test_iloc_version_1_fields_round_trip() {
        let iloc = Iloc {
            item_locations: vec![ItemLocation {
                item_id: 1,
                construction_method: 1,
                data_reference_index: 0,
                base_offset: 0,
                extents: vec![ItemLocationExtent {
                    item_reference_index: u32::MAX as u64 + 1,
                    offset: u32::MAX as u64 + 1,
                    length: u32::MAX as u64 + 2,
                }],
            }],
        };
        let mut buf = Vec::new();
        iloc.encode(&mut buf).unwrap();

        assert_eq!(buf[8], 1); // version 1
        assert_eq!(buf[12], 0x88); // 64-bit extent offset and length
        assert_eq!(buf[13], 0x08); // no base offset, 64-bit extent index
        assert_eq!(Iloc::decode(&mut buf.as_slice()).unwrap(), iloc);
    }

    #[test]
    fn test_iloc_version_2_item_id_round_trip() {
        let iloc = Iloc {
            item_locations: vec![ItemLocation {
                item_id: u16::MAX as u32 + 1,
                construction_method: 0,
                data_reference_index: 0,
                base_offset: 0,
                extents: vec![],
            }],
        };
        let mut buf = Vec::new();
        iloc.encode(&mut buf).unwrap();

        assert_eq!(buf[8], 2);
        assert_eq!(Iloc::decode(&mut buf.as_slice()).unwrap(), iloc);
    }

    #[test]
    fn test_iloc_version_2_item_count_round_trip() {
        let item_location = ItemLocation {
            item_id: 0,
            construction_method: 0,
            data_reference_index: 0,
            base_offset: 0,
            extents: vec![],
        };
        let iloc = Iloc {
            item_locations: vec![item_location; u16::MAX as usize + 1],
        };
        let mut buf = Vec::new();
        iloc.encode(&mut buf).unwrap();

        assert_eq!(buf[8], 2);
        assert_eq!(Iloc::decode(&mut buf.as_slice()).unwrap(), iloc);
    }

    #[test]
    fn test_iloc_rejects_unrepresentable_construction_method() {
        let iloc = Iloc {
            item_locations: vec![ItemLocation {
                item_id: 0,
                construction_method: 3,
                data_reference_index: 0,
                base_offset: 0,
                extents: vec![],
            }],
        };

        assert!(matches!(
            iloc.encode(&mut Vec::new()),
            Err(Error::InvalidSize)
        ));
    }

    #[test]
    fn test_iloc_rejects_too_many_extents() {
        let extent = ItemLocationExtent {
            item_reference_index: 0,
            offset: 0,
            length: 0,
        };
        let iloc = Iloc {
            item_locations: vec![ItemLocation {
                item_id: 0,
                construction_method: 0,
                data_reference_index: 0,
                base_offset: 0,
                extents: vec![extent; u16::MAX as usize + 1],
            }],
        };

        assert!(matches!(
            iloc.encode(&mut Vec::new()),
            Err(Error::TooLarge(kind)) if kind == Iloc::KIND
        ));
    }
}
